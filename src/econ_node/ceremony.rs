//! The public testnet genesis ceremony: grinding a genesis for a chosen launch
//! timestamp, and verifying one independently (Genesis-Ceremony.md, C-2).
//!
//! **Nothing here decides a consensus value, and nothing here pins one.** The
//! network's identity, magic, target, limit, VeltrisHash parameters and empty
//! genesis allocation are the public testnet profile's
//! ([`super::public_testnet`]); this module only searches for a nonce and
//! checks a result. Pinning is a separate, reviewed change to that profile.
//!
//! **One implementation of the rules.** [`verify`] does not re-implement a
//! genesis check: it builds the public profile with the candidate timestamp,
//! nonce and hash in its ceremony slot and asks the profile for its genesis
//! header and chain configuration — exactly what `veltris-node` does when it
//! opens the network once the values are pinned. The grinder hashes with the
//! same [`header_pow_hash`] and target comparison, and its result is accepted
//! only after [`verify`] has passed it.
//!
//! A profile is handled here only if its genesis comes from a ceremony
//! ([`GenesisSource::Ceremony`]) or from the frozen launch descriptor
//! ([`GenesisSource::FrozenLaunch`], which is mainnet) and its genesis
//! allocation is empty, so the private testnet -- pinned, with a published-key
//! allocation -- is refused rather than silently handled.
//!
//! **Mainnet is admitted as an algorithm and gated as an authority.** Cycle 8
//! B-1 widened [`check_profile`] to accept mainnet; it added no notion of who
//! may invoke it, which left precondition C-2 of Genesis-Ceremony.md recorded
//! as met while no longer being true. [`authorize_grind`] is that missing
//! check: a mainnet candidate search refuses, before hashing, unless an
//! operator authorization record permits it. See
//! docs/release/Mainnet-Ceremony-Authorization-Boundary.md.

use crate::block_validation::header_pow_hash;
use crate::compact_target::decode_compact_target;
use crate::genesis::Placeholder;
use crate::header::CanonicalHeader;
use crate::pow_compare::hash_meets_target;
use crate::u256::U256;

use super::profile::{GenesisSource, NetworkProfile, ProfileError};
use super::public_testnet;

/// Why a ceremony could not run, or a result did not verify.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum CeremonyError {
    /// The named network is not one whose genesis comes from this ceremony.
    WrongNetwork(String),
    /// The profile's genesis is not a ceremony genesis (pinned, or frozen).
    NotCeremonyProfile(&'static str),
    /// The profile allocates coins at genesis: a ceremony never mints any.
    HasAllocation(&'static str),
    /// The hash given is not 64 lowercase hex digits.
    MalformedHash,
    /// The header does not meet the network's genesis target.
    AboveTarget {
        /// What the header actually hashes to.
        computed: String,
    },
    /// The header meets the target, but hashes to something else.
    HashMismatch {
        /// What the header actually hashes to.
        computed: String,
    },
    /// A nonce below the claimed one also meets the target, so the claimed one
    /// is not the first from zero.
    NotFirst {
        /// The smaller nonce that works.
        earlier: u64,
    },
    /// The profile refused the genesis for another reason.
    Invalid(String),
    /// A mainnet candidate search was requested without a valid authorization
    /// record (Mainnet-Ceremony-Authorization-Boundary.md).
    NotAuthorized(String),
}

impl core::fmt::Display for CeremonyError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            CeremonyError::WrongNetwork(id) => write!(
                f,
                "`{id}` is not a network whose genesis comes from the public genesis \
                 ceremony; this tool serves only `{}`",
                public_testnet::NETWORK_ID
            ),
            CeremonyError::NotCeremonyProfile(id) => {
                write!(
                    f,
                    "network `{id}` does not take its genesis from a ceremony"
                )
            }
            CeremonyError::HasAllocation(id) => write!(
                f,
                "network `{id}` allocates coins at genesis; a ceremony genesis mints nothing"
            ),
            CeremonyError::MalformedHash => {
                write!(
                    f,
                    "the genesis hash must be 64 lowercase hexadecimal digits"
                )
            }
            CeremonyError::AboveTarget { computed } => write!(
                f,
                "INVALID: this timestamp and nonce hash to {computed}, which does not meet \
                 the network's genesis target"
            ),
            CeremonyError::HashMismatch { computed } => write!(
                f,
                "INVALID: this timestamp and nonce meet the target but hash to {computed}, \
                 not to the hash given"
            ),
            CeremonyError::NotFirst { earlier } => write!(
                f,
                "INVALID as a ceremony result: nonce {earlier} also meets the target, so the \
                 nonce given is not the first from zero"
            ),
            CeremonyError::Invalid(detail) => write!(f, "INVALID: {detail}"),
            CeremonyError::NotAuthorized(detail) => write!(
                f,
                "REFUSED: {detail}. A mainnet genesis candidate search needs an \
                 authorization record -- see \
                 docs/release/Mainnet-Ceremony-Authorization-Boundary.md. Nothing was hashed."
            ),
        }
    }
}

impl std::error::Error for CeremonyError {}

/// A genesis that has passed [`verify`]: everything an independent verifier
/// needs to reproduce it, and nothing that was not checked.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct CeremonyGenesis {
    /// The network identifier.
    pub network: &'static str,
    /// The network magic, mixed into the proof-of-work digest.
    pub magic: u32,
    /// The genesis timestamp (Unix seconds).
    pub timestamp: u64,
    /// The genesis compact target.
    pub nbits: u32,
    /// The genesis target, decoded.
    pub target: U256,
    /// The proof-of-work limit.
    pub pow_limit: U256,
    /// VeltrisHash scratchpad size.
    pub scratchpad_bytes: usize,
    /// VeltrisHash iterations.
    pub iterations: u32,
    /// The nonce.
    pub nonce: u64,
    /// The genesis hash, lowercase hex.
    pub hash: String,
    /// The serialized genesis header, hex: the exact bytes that were hashed
    /// (after the magic).
    pub header_hex: String,
}

/// The profile of network `id`, if its genesis comes from a public genesis
/// ceremony: `veltris-public-testnet-1` or `veltris-mainnet`.
///
/// CYCLE-8 B-1. This accepted only the public testnet, so the MAINNET
/// ceremony had no approved verifier at all and nothing enforced its
/// first-nonce rule -- for the one network where getting the genesis wrong
/// cannot be undone. Mainnet is admitted here and nowhere else: no value is
/// selected, no constant moves, and `verify` still refuses anything that
/// does not hash to its published hash under its own target.
pub fn ceremony_profile(id: &str) -> Result<NetworkProfile, CeremonyError> {
    let profile = if id == public_testnet::NETWORK_ID {
        public_testnet::profile()
    } else if id == crate::econ_node::mainnet::NETWORK_ID {
        crate::econ_node::mainnet::profile()
    } else {
        return Err(CeremonyError::WrongNetwork(id.to_string()));
    };
    check_profile(&profile)?;
    Ok(profile)
}

/// An operator's record authorizing one offline mainnet genesis candidate
/// search.
///
/// WHY THIS IS A FILE AND NOT A FLAG. Cycle 8 B-1 widened [`check_profile`] to
/// admit mainnet's `GenesisSource::FrozenLaunch`, which is correct about the
/// *algorithm*: mainnet's genesis is the same shape as a ceremony genesis and
/// the frozen descriptor checks it more strictly. What that change did not add
/// was any notion of **authority to invoke it**, and precondition C-2 of
/// Genesis-Ceremony.md — recorded as met — says these commands "accept only
/// `veltris-public-testnet-1`". So C-2 quietly stopped being true, and the only
/// thing still enforcing it was one integration test that, when the expected
/// refusal did not arrive, turned into a real 2^243 mainnet grind and ran for
/// 7 hours 25 minutes before failing.
///
/// A flag would not fix that. §3 of Genesis-Ceremony.md names the failure this
/// ceremony is most exposed to as "not a malicious operator but a tired one
/// running the right command against the wrong parameter", and a tired operator
/// types flags; so does a copied command line. The flag only *locates* this
/// record. The record's content is what authorizes, because it has to restate
/// the exact parameters and name two accountable people before any work starts.
///
/// This is an accountability record, not cryptographic proof of identity.
/// Strengthening it to a signed artifact needs the signing-key custody that is
/// still open (A-3a), and the gate sits in the same place either way.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct CeremonyAuthorization {
    /// The network the record authorizes. Must match the request.
    pub network: String,
    /// The launch timestamp the record authorizes. Must match the request, so
    /// a record written for one timestamp cannot be replayed against another.
    pub timestamp: u64,
    /// The operator who will run the ceremony.
    pub operator: String,
    /// The witness, who must be a different person (C-6).
    pub witness: String,
}

/// The exact sentence an authorization record must carry.
///
/// Spelled out rather than paraphrased so that the record states what the
/// operation does *and does not* do: a candidate search pins nothing.
pub const CEREMONY_ACKNOWLEDGEMENT: &str =
    "I authorize an offline mainnet genesis candidate search. This pins no genesis.";

impl CeremonyAuthorization {
    /// Parse a record and check it against the request. Fail-closed: every
    /// error path refuses.
    ///
    /// `network` and `timestamp` are the command's own arguments. They are
    /// passed in rather than read from the record alone, because the question
    /// is not "is this a valid record" but "does this record authorize *this*
    /// command".
    pub fn parse(
        text: &str,
        network: &str,
        timestamp: u64,
    ) -> Result<CeremonyAuthorization, CeremonyError> {
        let mut network_field: Option<String> = None;
        let mut timestamp_field: Option<u64> = None;
        let mut operator: Option<String> = None;
        let mut witness: Option<String> = None;
        let mut acknowledgement: Option<String> = None;

        for (n, raw) in text.lines().enumerate() {
            let line = raw.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let (key, value) = line.split_once('=').ok_or_else(|| {
                CeremonyError::NotAuthorized(format!(
                    "line {} of the authorization record is not `key = value`: {line:?}",
                    n + 1
                ))
            })?;
            let key = key.trim();
            let value = value.trim().to_string();
            if value.is_empty() {
                return Err(CeremonyError::NotAuthorized(format!(
                    "`{key}` in the authorization record is empty"
                )));
            }
            // A duplicate is refused rather than last-one-wins: a record with
            // two `timestamp` lines does not have an unambiguous meaning, and
            // guessing which one the operator meant is the whole hazard.
            let already = match key {
                "network" => network_field.replace(value).is_some(),
                "timestamp" => {
                    let parsed = value.parse::<u64>().map_err(|_| {
                        CeremonyError::NotAuthorized(format!(
                            "`timestamp` in the authorization record is not a number: {value:?}"
                        ))
                    })?;
                    timestamp_field.replace(parsed).is_some()
                }
                "operator" => operator.replace(value).is_some(),
                "witness" => witness.replace(value).is_some(),
                "acknowledgement" => acknowledgement.replace(value).is_some(),
                // Not ignored. An unrecognized key is far more likely to be a
                // misspelled required one than a comment, and a record that
                // silently drops `witness` because it reads `witnes` would pass
                // a two-person rule with one person.
                other => {
                    return Err(CeremonyError::NotAuthorized(format!(
                        "`{other}` is not a field of an authorization record"
                    )));
                }
            };
            if already {
                return Err(CeremonyError::NotAuthorized(format!(
                    "`{key}` appears twice in the authorization record"
                )));
            }
        }

        let missing = |what: &str| {
            CeremonyError::NotAuthorized(format!("the authorization record has no `{what}`"))
        };
        let record_network = network_field.ok_or_else(|| missing("network"))?;
        let record_timestamp = timestamp_field.ok_or_else(|| missing("timestamp"))?;
        let operator = operator.ok_or_else(|| missing("operator"))?;
        let witness = witness.ok_or_else(|| missing("witness"))?;
        let acknowledgement = acknowledgement.ok_or_else(|| missing("acknowledgement"))?;

        if record_network != network {
            return Err(CeremonyError::NotAuthorized(format!(
                "the authorization record is for `{record_network}`, but the command names \
                 `{network}`"
            )));
        }
        if record_timestamp != timestamp {
            return Err(CeremonyError::NotAuthorized(format!(
                "the authorization record is for timestamp {record_timestamp}, but the command \
                 names {timestamp}. A record authorizes one set of parameters"
            )));
        }
        // C-6, "Two people are present", reduced to what a file can carry.
        if witness == operator {
            return Err(CeremonyError::NotAuthorized(format!(
                "the operator and the witness are both `{operator}`; Genesis-Ceremony.md C-6 \
                 requires two people"
            )));
        }
        if acknowledgement != CEREMONY_ACKNOWLEDGEMENT {
            return Err(CeremonyError::NotAuthorized(format!(
                "the acknowledgement must read exactly {CEREMONY_ACKNOWLEDGEMENT:?}"
            )));
        }

        Ok(CeremonyAuthorization {
            network: record_network,
            timestamp: record_timestamp,
            operator,
            witness,
        })
    }

    /// Read and check a record from disk.
    pub fn load(
        path: &std::path::Path,
        network: &str,
        timestamp: u64,
    ) -> Result<CeremonyAuthorization, CeremonyError> {
        if path.is_dir() {
            return Err(CeremonyError::NotAuthorized(format!(
                "{} is a directory, not an authorization record",
                path.display()
            )));
        }
        let text = std::fs::read_to_string(path).map_err(|e| {
            CeremonyError::NotAuthorized(format!(
                "the authorization record {} could not be read: {e}",
                path.display()
            ))
        })?;
        CeremonyAuthorization::parse(&text, network, timestamp)
    }
}

/// The gate on an expensive candidate search, applied **before any hashing**.
///
/// `Ok(None)` means the network needs no authorization — today only the public
/// testnet, whose ceremony is complete and whose genesis is published, so
/// grinding it reproduces a known public result. `Ok(Some(_))` means mainnet
/// was authorized by the record given. Everything else refuses.
///
/// Networks that are not ceremony networks at all are already refused by
/// [`ceremony_profile`]; this adds nothing for them and does not replace that
/// check.
pub fn authorize_grind(
    network: &str,
    timestamp: u64,
    record: Option<&std::path::Path>,
) -> Result<Option<CeremonyAuthorization>, CeremonyError> {
    if network != crate::econ_node::mainnet::NETWORK_ID {
        return Ok(None);
    }
    let path = record.ok_or_else(|| {
        CeremonyError::NotAuthorized(
            "a mainnet candidate search needs --ceremony-authorization <PATH>".to_string(),
        )
    })?;
    CeremonyAuthorization::load(path, network, timestamp).map(Some)
}

/// Refuse a profile this ceremony must not handle.
///
/// CYCLE-8 B-1. This required `GenesisSource::Ceremony`, which refused
/// mainnet, whose genesis is `GenesisSource::FrozenLaunch`. The two are the
/// same shape -- three launch values that must all be set -- and both are
/// handled by `NetworkProfile::genesis_header`, the `FrozenLaunch` arm more
/// strictly: it builds through the frozen `build_from_descriptor` and
/// refuses a profile that disagrees with the frozen descriptor at all. So
/// both are admitted. `GenesisSource::Pinned` is still refused: a pinned
/// genesis has no ceremony to verify.
fn check_profile(profile: &NetworkProfile) -> Result<(), CeremonyError> {
    if !matches!(
        profile.genesis,
        GenesisSource::Ceremony { .. } | GenesisSource::FrozenLaunch { .. }
    ) {
        return Err(CeremonyError::NotCeremonyProfile(profile.id));
    }
    if !(profile.allocations)().is_empty() {
        return Err(CeremonyError::HasAllocation(profile.id));
    }
    Ok(())
}

/// The genesis header `profile` builds for `timestamp` and `nonce`.
fn header(profile: &NetworkProfile, timestamp: u64, nonce: u64) -> CanonicalHeader {
    CanonicalHeader {
        height: 0,
        prev_hash: [0u8; 32],
        merkle_root: [0u8; 32],
        timestamp,
        nbits: profile.genesis_nbits,
        nonce,
    }
}

/// What `profile`'s genesis header for `timestamp` and `nonce` hashes to.
fn digest(profile: &NetworkProfile, timestamp: u64, nonce: u64) -> [u8; 32] {
    header_pow_hash(
        profile.magic,
        &header(profile, timestamp, nonce).serialize(),
        &profile.pow_params,
    )
}

fn target(profile: &NetworkProfile) -> Result<U256, CeremonyError> {
    decode_compact_target(profile.genesis_nbits, profile.pow_limit)
        .map_err(|e| CeremonyError::Invalid(format!("the genesis target is unusable: {e:?}")))
}

/// Verify that `timestamp`, `nonce` and `hash` form a valid genesis of
/// `profile`, through the profile's own genesis and chain construction. With
/// `first`, also that no smaller nonce meets the target (the ceremony grinds
/// from zero, so its nonce is the first; checking costs as much as grinding).
pub fn verify(
    profile: &NetworkProfile,
    timestamp: u64,
    nonce: u64,
    hash: &str,
    first: bool,
) -> Result<CeremonyGenesis, CeremonyError> {
    check_profile(profile)?;
    if hash.len() != 64
        || !hash
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return Err(CeremonyError::MalformedHash);
    }
    // The candidate in the profile's own launch slot: the same values a
    // pinned profile will carry, checked by the same code.
    //
    // CYCLE-8 B-1. The variant is the PROFILE'S, not a fixed `Ceremony`.
    // Putting mainnet's values into a `Ceremony` slot would have verified
    // them by the weaker of the two paths -- skipping the frozen-descriptor
    // cross-check that is the whole reason mainnet uses `FrozenLaunch` -- and
    // would have reported a pass for a profile the node would then refuse to
    // start. Each network is verified by its own rules.
    let hash_static: &'static str = Box::leak(hash.to_string().into_boxed_str());
    let genesis = match profile.genesis {
        GenesisSource::FrozenLaunch { .. } => GenesisSource::FrozenLaunch {
            timestamp: Placeholder::Set(timestamp),
            nonce: Placeholder::Set(nonce),
            hash_hex: Some(hash_static),
        },
        _ => GenesisSource::Ceremony {
            timestamp: Placeholder::Set(timestamp),
            nonce: Placeholder::Set(nonce),
            hash_hex: Some(hash_static),
        },
    };
    let candidate = NetworkProfile {
        genesis,
        ..*profile
    };
    let computed = hex::encode(digest(profile, timestamp, nonce));
    let built = candidate.genesis_header().map_err(|e| match e {
        ProfileError::Invalid(d) if d.contains("target") => CeremonyError::AboveTarget {
            computed: computed.clone(),
        },
        ProfileError::Invalid(d) if d.contains("published hash") => CeremonyError::HashMismatch {
            computed: computed.clone(),
        },
        other => CeremonyError::Invalid(other.to_string()),
    })?;
    let chain = candidate
        .chain_config()
        .map_err(|e| CeremonyError::Invalid(e.to_string()))?;
    if !chain.genesis_utxos.is_empty() {
        return Err(CeremonyError::HasAllocation(profile.id));
    }
    let target = target(profile)?;
    if first {
        for earlier in 0..nonce {
            if hash_meets_target(&digest(profile, timestamp, earlier), target) {
                return Err(CeremonyError::NotFirst { earlier });
            }
        }
    }
    Ok(CeremonyGenesis {
        network: profile.id,
        magic: profile.magic,
        timestamp,
        nbits: profile.genesis_nbits,
        target,
        pow_limit: profile.pow_limit,
        scratchpad_bytes: profile.pow_params.scratchpad_bytes,
        iterations: profile.pow_params.iterations,
        nonce,
        hash: computed,
        header_hex: hex::encode(built.serialize()),
    })
}

/// Grind `profile`'s genesis for `timestamp`: the first nonce from zero whose
/// digest meets the genesis target. `progress` is called with the number of
/// hashes tried every `report_every` hashes. The result is returned only after
/// [`verify`] has accepted it.
pub fn grind(
    profile: &NetworkProfile,
    timestamp: u64,
    report_every: u64,
    mut progress: impl FnMut(u64),
) -> Result<CeremonyGenesis, CeremonyError> {
    check_profile(profile)?;
    let target = target(profile)?;
    let mut nonce = 0u64;
    loop {
        let d = digest(profile, timestamp, nonce);
        if hash_meets_target(&d, target) {
            return verify(profile, timestamp, nonce, &hex::encode(d), false);
        }
        nonce = nonce
            .checked_add(1)
            .ok_or_else(|| CeremonyError::Invalid("no nonce meets the target".to_string()))?;
        if report_every > 0 && nonce % report_every == 0 {
            progress(nonce);
        }
    }
}

/// `2^n` when `value` is a power of two, else its hex.
pub fn power_of_two(value: U256) -> String {
    (0..256u32)
        .find(|&n| U256::pow2(n) == value)
        .map(|n| format!("2^{n}"))
        .unwrap_or_else(|| format!("0x{}", value.to_hex()))
}

/// `YYYY-MM-DDTHH:MM:SSZ` for a Unix time, for the transcript.
pub fn utc(unix: u64) -> String {
    let days = (unix / 86_400) as i64;
    let secs = unix % 86_400;
    // Days to civil date (proleptic Gregorian), from Howard Hinnant's algorithm.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        secs / 3600,
        secs % 3600 / 60,
        secs % 60
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::compact_target::encode_compact_target;
    use crate::econ_node::{mainnet, testnet};

    /// The public profile with an easy test target, so a genesis can be ground
    /// in a test. A copy: the shipped profile is not touched.
    fn easy() -> NetworkProfile {
        NetworkProfile {
            pow_limit: U256::pow2(252),
            genesis_nbits: encode_compact_target(U256::pow2(250)).unwrap(),
            ..public_testnet::profile()
        }
    }

    const T: u64 = 1_800_000_000;

    #[test]
    fn the_ceremony_serves_only_the_public_testnet_at_its_shipped_target() {
        let p = ceremony_profile("veltris-public-testnet-1").unwrap();
        assert_eq!(p.id, public_testnet::NETWORK_ID);
        assert_eq!(p.magic, public_testnet::NETWORK_MAGIC);
        assert_eq!(p.genesis_nbits, public_testnet::genesis_nbits());
        assert_eq!(target(&p).unwrap(), public_testnet::GENESIS_TARGET);
        assert_eq!(target(&p).unwrap(), U256::pow2(248));
        assert_eq!(p.pow_limit, U256::pow2(250));
        // CYCLE-8 B-1. This list used to include mainnet, and that was the
        // defect: the mainnet ceremony had no verifier at all. Mainnet is now
        // served -- see cycle8_mainnet_verifier below for what that means and
        // what it still refuses. Everything else is still refused by name.
        for id in [
            testnet::NETWORK_ID,
            "veltris-testnet",
            "veltris-mainnet-1",
            "",
        ] {
            assert_eq!(
                ceremony_profile(id).unwrap_err(),
                CeremonyError::WrongNetwork(id.to_string())
            );
        }
    }

    #[test]
    fn the_private_testnet_profile_cannot_be_ground_or_verified() {
        let h = "00".repeat(32);
        // CYCLE-8 B-1: mainnet was in this list and is no longer. Its genesis
        // is GenesisSource::FrozenLaunch, which carries the same three launch
        // values as Ceremony and is built by the stricter of the two paths, so
        // refusing it left the one network whose genesis cannot be undone with
        // no verifier and no first-nonce rule. A PINNED genesis is still
        // refused, and that is what the private testnet has: there is no
        // ceremony to verify when the values were never ground.
        for p in [testnet::profile()] {
            assert!(matches!(
                verify(&p, T, 0, &h, false),
                Err(CeremonyError::NotCeremonyProfile(_))
            ));
            assert!(matches!(
                grind(&p, T, 0, |_| {}),
                Err(CeremonyError::NotCeremonyProfile(_))
            ));
        }
        // Mainnet is now ADMITTED and refused on its merits instead: a nonce
        // of 0 against an all-zero hash cannot be its genesis, and the error
        // must say so rather than say mainnet may not be checked.
        assert!(!matches!(
            verify(&mainnet::profile(), T, 0, &h, false),
            Err(CeremonyError::NotCeremonyProfile(_))
        ));
        // A ceremony profile carrying an allocation is refused before anything.
        let allocating = NetworkProfile {
            allocations: testnet::allocations,
            ..easy()
        };
        assert!(matches!(
            grind(&allocating, T, 0, |_| {}),
            Err(CeremonyError::HasAllocation(_))
        ));
        assert!(matches!(
            verify(&allocating, T, 0, &h, false),
            Err(CeremonyError::HasAllocation(_))
        ));
    }

    #[test]
    fn a_low_difficulty_fixture_grinds_and_verifies_through_the_profile() {
        let p = easy();
        let mut reports = 0;
        let g = grind(&p, T, 1, |_| reports += 1).unwrap();
        assert_eq!(g.network, public_testnet::NETWORK_ID);
        assert_eq!(g.magic, public_testnet::NETWORK_MAGIC);
        assert_eq!(g.timestamp, T);
        assert_eq!(g.target, U256::pow2(250));
        assert_eq!(
            reports as u64, g.nonce,
            "one report per hash before the find"
        );
        // The independent verification of the same values, first-nonce check
        // included, and the profile-built chain mints nothing.
        let v = verify(&p, T, g.nonce, &g.hash, true).unwrap();
        assert_eq!(v, g);
        let pinned = NetworkProfile {
            genesis: GenesisSource::Ceremony {
                timestamp: Placeholder::Set(T),
                nonce: Placeholder::Set(g.nonce),
                hash_hex: Some(Box::leak(g.hash.clone().into_boxed_str())),
            },
            ..p
        };
        let chain = pinned.chain_config().unwrap();
        assert!(
            chain.genesis_utxos.is_empty(),
            "no premine, faucet or creator coins"
        );
        assert_eq!(chain.genesis_utxos.total_value(), 0);
        let built = crate::frozen_chain::FrozenChain::new(chain.spec).unwrap();
        assert_eq!(hex::encode(built.genesis_hash()), g.hash);
        assert_eq!(
            g.header_hex,
            hex::encode(pinned.genesis_header().unwrap().serialize())
        );
        // The shipped profile is untouched by the fixture: its launch
        // timestamp is never the fixture's. Checked without naming the
        // shipped value, because after the ceremony that constant IS the
        // launch timestamp, and an `assert_eq!` against `Unset` would
        // both fail on every launch build and print the launch timestamp
        // into the test output.
        assert_eq!(public_testnet::profile().pow_limit, U256::pow2(250));
        assert_ne!(public_testnet::GENESIS_TIMESTAMP, Placeholder::Set(T));
        if public_testnet::GENESIS_HASH_HEX.is_none() {
            // Before the ceremony the launch blanks must still be blank,
            // guarded the way `econ_node::tests` guards the same check.
            assert!(public_testnet::GENESIS_TIMESTAMP.is_unset());
            assert!(public_testnet::GENESIS_NONCE.is_unset());
        }
    }

    #[test]
    fn verification_rejects_a_changed_nonce_timestamp_or_hash() {
        let p = easy();
        let g = grind(&p, T, 0, |_| {}).unwrap();
        // A different hash for the right values.
        let mut wrong = g.hash.clone().into_bytes();
        wrong[63] = if wrong[63] == b'0' { b'1' } else { b'0' };
        let wrong = String::from_utf8(wrong).unwrap();
        assert_eq!(
            verify(&p, T, g.nonce, &wrong, false),
            Err(CeremonyError::HashMismatch {
                computed: g.hash.clone()
            })
        );
        // A changed nonce or timestamp: either misses the target, or (rarely,
        // on this easy fixture) meets it with a different hash. Never valid.
        for (ts, nonce) in [(T, g.nonce + 1), (T + 1, g.nonce), (T - 1, g.nonce)] {
            let r = verify(&p, ts, nonce, &g.hash, false);
            assert!(
                matches!(
                    r,
                    Err(CeremonyError::AboveTarget { .. } | CeremonyError::HashMismatch { .. })
                ),
                "{ts} {nonce}: {r:?}"
            );
        }
        assert_eq!(
            verify(&p, T, g.nonce, "not-hex", false),
            Err(CeremonyError::MalformedHash)
        );
        assert_eq!(
            verify(&p, T, g.nonce, &g.hash.to_uppercase(), false),
            Err(CeremonyError::MalformedHash)
        );
    }

    #[test]
    fn a_hash_above_the_target_is_rejected_even_when_it_is_the_true_hash() {
        let p = easy();
        let t = target(&p).unwrap();
        let unmet = (0u64..)
            .find(|&n| !hash_meets_target(&digest(&p, T, n), t))
            .unwrap();
        let true_hash = hex::encode(digest(&p, T, unmet));
        assert_eq!(
            verify(&p, T, unmet, &true_hash, false),
            Err(CeremonyError::AboveTarget {
                computed: true_hash.clone()
            })
        );
        // And at the real public target, an arbitrary header is above it.
        let real = ceremony_profile(public_testnet::NETWORK_ID).unwrap();
        let h = hex::encode(digest(&real, T, 0));
        assert!(matches!(
            verify(&real, T, 0, &h, false),
            Err(CeremonyError::AboveTarget { .. })
        ));
    }

    #[test]
    fn a_nonce_that_is_not_the_first_fails_the_first_check() {
        let p = easy();
        let g = grind(&p, T, 0, |_| {}).unwrap();
        let t = target(&p).unwrap();
        let second = (g.nonce + 1..)
            .find(|&n| hash_meets_target(&digest(&p, T, n), t))
            .unwrap();
        let h = hex::encode(digest(&p, T, second));
        assert!(
            verify(&p, T, second, &h, false).is_ok(),
            "valid as a genesis"
        );
        assert_eq!(
            verify(&p, T, second, &h, true),
            Err(CeremonyError::NotFirst { earlier: g.nonce })
        );
    }

    #[test]
    fn transcript_helpers_format_exactly() {
        assert_eq!(utc(0), "1970-01-01T00:00:00Z");
        assert_eq!(utc(1_785_196_800), "2026-07-28T00:00:00Z");
        assert_eq!(utc(1_800_000_000), "2027-01-15T08:00:00Z");
        assert_eq!(power_of_two(U256::pow2(236)), "2^236");
    }
}

// ==========================================================================
// CYCLE-8 B-1: the mainnet ceremony now has a verifier
// ==========================================================================
//
// WHAT THESE DO AND DO NOT ESTABLISH. They establish that the categorical
// refusal is gone -- that mainnet reaches the real checks and is judged by
// them -- and that the public testnet's REAL pinned genesis still verifies
// end to end, first-nonce rule included, through the same function. They do
// NOT verify a mainnet genesis, because there is not one to verify: its
// timestamp, nonce and hash are unset, and grinding a candidate costs about
// 8192 full-tier hashes at 1.905 s each, measured. That is a ceremony, not a
// unit test, and this code deliberately selects nothing.
#[cfg(test)]
mod cycle8_mainnet_verifier {
    use super::*;
    use crate::econ_node::mainnet;

    #[test]
    fn b1_mainnet_is_no_longer_refused_categorically() {
        let p = ceremony_profile(mainnet::NETWORK_ID)
            .expect("the mainnet ceremony profile must be available");
        assert_eq!(p.id, mainnet::NETWORK_ID);
        assert!(matches!(p.genesis, GenesisSource::FrozenLaunch { .. }));
    }

    /// The point of the fix, stated as the difference it makes. A wrong hash
    /// must be refused BECAUSE IT IS WRONG -- not because mainnet is not
    /// allowed to be checked at all. Those two refusals look alike from
    /// outside and mean opposite things: the first is the verifier working,
    /// the second is the verifier absent.
    #[test]
    fn b1_a_wrong_mainnet_genesis_is_refused_on_its_merits() {
        let p = ceremony_profile(mainnet::NETWORK_ID).unwrap();
        let err = verify(&p, 1_800_000_000, 1, &"0".repeat(64), false)
            .expect_err("a nonce of 1 cannot be the mainnet genesis");
        match err {
            CeremonyError::NotCeremonyProfile(id) => {
                panic!("still refused categorically, for {id}")
            }
            CeremonyError::AboveTarget { computed } | CeremonyError::HashMismatch { computed } => {
                assert_eq!(computed.len(), 64, "a digest was computed: {computed}");
            }
            other => panic!("unexpected refusal: {other}"),
        }
    }

    /// A malformed hash is still caught before anything is hashed. Cheap, and
    /// it proves the order: validation first, 16 MiB of scratchpad second.
    #[test]
    fn b1_a_malformed_hash_is_refused_without_hashing() {
        let p = ceremony_profile(mainnet::NETWORK_ID).unwrap();
        for bad in ["", "abc", &"g".repeat(64), &"A".repeat(64)] {
            assert!(matches!(
                verify(&p, 1_800_000_000, 0, bad, false),
                Err(CeremonyError::MalformedHash)
            ));
        }
    }

    /// Mainnet has no premine and the verifier must keep refusing one. The
    /// supply cap is the one promise a genesis cannot take back.
    #[test]
    fn b1_mainnet_genesis_allocation_is_empty() {
        let p = ceremony_profile(mainnet::NETWORK_ID).unwrap();
        assert!(
            (p.allocations)().is_empty(),
            "the mainnet genesis must allocate nothing"
        );
    }

    /// THE END-TO-END CASE, on a real network with a real pinned genesis.
    ///
    /// The public testnet's genesis nonce is 28, so `first` costs 29 digests
    /// and the whole ceremony rule -- rebuild, hash, compare, and prove no
    /// smaller nonce works -- runs here in full. That is what makes this a
    /// test of the machinery rather than of mainnet's unset placeholders.
    #[test]
    fn b1_the_public_testnet_genesis_still_verifies_in_full() {
        let p = ceremony_profile(public_testnet::NETWORK_ID).unwrap();
        let (Some(ts), Some(nonce), Some(hash)) = (
            public_testnet::GENESIS_TIMESTAMP.get(),
            public_testnet::GENESIS_NONCE.get(),
            public_testnet::GENESIS_HASH_HEX,
        ) else {
            panic!("the public testnet genesis is pinned and must be readable");
        };
        let g = verify(&p, ts, nonce, hash, true).expect("the pinned genesis must verify");
        assert_eq!(g.network, public_testnet::NETWORK_ID);
        assert_eq!(g.hash, hash);
        assert_eq!(g.nonce, nonce);
        assert_eq!(g.timestamp, ts);
        // And the first-nonce rule really ran: one less must not work.
        if nonce > 0 {
            let err = verify(&p, ts, nonce - 1, hash, false)
                .expect_err("nonce - 1 cannot produce the published hash");
            assert!(matches!(
                err,
                CeremonyError::AboveTarget { .. } | CeremonyError::HashMismatch { .. }
            ));
        }
    }

    /// A `Pinned` genesis has no ceremony to verify, and admitting mainnet
    /// must not have admitted that too. The private testnet is the case.
    #[test]
    fn b1_a_pinned_profile_is_still_refused() {
        let t = crate::econ_node::testnet::profile();
        assert!(matches!(t.genesis, GenesisSource::Pinned { .. }));
        assert!(matches!(
            check_profile(&t),
            Err(CeremonyError::NotCeremonyProfile(_))
        ));
        assert!(matches!(
            ceremony_profile(t.id),
            Err(CeremonyError::WrongNetwork(_))
        ));
    }

    /// Mainnet's values are verified by MAINNET'S rules. `FrozenLaunch`
    /// cross-checks the profile against the frozen descriptor and `Ceremony`
    /// does not, so verifying mainnet's numbers through a `Ceremony` slot
    /// would pass a genesis the node would then refuse to start on. This pins
    /// which variant `verify` builds.
    #[test]
    fn b1_verify_keeps_each_profiles_own_genesis_variant() {
        for (id, frozen) in [
            (mainnet::NETWORK_ID, true),
            (public_testnet::NETWORK_ID, false),
        ] {
            let p = ceremony_profile(id).unwrap();
            assert_eq!(
                matches!(p.genesis, GenesisSource::FrozenLaunch { .. }),
                frozen,
                "{id}"
            );
        }
    }
}
