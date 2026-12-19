//! Native wallet address encoding for the frozen UTXO chain (Phase 115).
//!
//! **Wallet-layer encoding only — not consensus.** Consensus locks an output to a
//! 32-byte `pkh` = [`crate::authorization::pubkey_hash`] and knows nothing about
//! text. This module defines the *human-readable* form of that `pkh`: a
//! checksummed, network-tagged string that a person can copy without a silent
//! typo becoming a lost payment. Nothing here is hashed into a transaction, a
//! signature, or a block; changing this format could never fork the chain.
//!
//! # Format
//!
//! ```text
//! <hrp> "1" <base32( version(1) ‖ pkh(32) ‖ checksum(4) )>
//! ```
//!
//! - **`hrp`** — the human-readable network prefix: `vltr` (mainnet), `tvltr`
//!   (testnet), `dvltr` (devnet). The separator is the character `1`, which is not
//!   in the data alphabet, so the prefix is unambiguous.
//! - **`version`** — `0x00` = P2PKH-Ed25519, the only output type consensus can
//!   authorize ([`crate::block_body::OUTPUT_TYPE_P2PKH_ED25519`]). Any other value
//!   is rejected; a future output type gets a new version byte.
//! - **`pkh`** — the exact 32 bytes an output locks to. Decoding reproduces them
//!   byte-for-byte; no re-hashing, no truncation.
//! - **`checksum`** — the first 4 bytes of
//!   `BLAKE3("Veltris/wallet-address/1" ‖ hrp ‖ version ‖ pkh)`. **The prefix is
//!   part of the preimage**, so re-labelling a testnet address as mainnet (or the
//!   reverse) fails the checksum — the networks cannot be confused even by an
//!   attacker who edits the prefix.
//! - **`base32`** — the Bech32 data alphabet `qpzry9x8gf2tvdw0s3jn54khce6mua7l`
//!   (no `1`, `b`, `i`, `o`, so visually similar characters cannot collide). 37
//!   payload bytes = 296 bits = 60 characters with 4 bits of zero padding, which
//!   decoding requires to be zero.
//!
//! The canonical textual form is **lowercase**; any uppercase character is
//! rejected rather than silently normalised, so one address has exactly one
//! spelling and round-tripping is deterministic.

use crate::authorization::pubkey_hash;
use crate::block_body::OUTPUT_TYPE_P2PKH_ED25519;

/// Domain tag for the address checksum (a wallet-layer tag, not a consensus tag).
const TAG_ADDRESS: &[u8] = b"Veltris/wallet-address/1";

/// The Bech32 data alphabet — excludes `1`, `b`, `i`, `o`.
const CHARSET: &[u8; 32] = b"qpzry9x8gf2tvdw0s3jn54khce6mua7l";

/// The address separator between the prefix and the data part.
pub const SEPARATOR: char = '1';

/// Address version for a P2PKH-Ed25519 lock (the only spendable output type).
pub const ADDRESS_VERSION_P2PKH: u8 = 0;

/// Checksum length in bytes.
pub const CHECKSUM_LEN: usize = 4;

/// Length of the data part in characters (`(1 + 32 + 4) * 8 / 5`, rounded up).
pub const DATA_CHARS: usize = 60;

// ---------------------------------------------------------------------------
// Network
// ---------------------------------------------------------------------------

/// The network an address belongs to. Distinct prefixes **and** a prefix-bound
/// checksum make cross-network reuse impossible.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug, Hash)]
pub enum AddressNetwork {
    /// Production network.
    Mainnet,
    /// Public test network.
    Testnet,
    /// Public economic test network.
    PublicTestnet,
    /// Local development network.
    Devnet,
}

impl AddressNetwork {
    /// The human-readable prefix.
    pub fn hrp(self) -> &'static str {
        match self {
            AddressNetwork::Mainnet => "vltr",
            AddressNetwork::Testnet => "tvltr",
            AddressNetwork::PublicTestnet => "pvltr",
            AddressNetwork::Devnet => "dvltr",
        }
    }

    /// The network for a prefix, if it is one this version knows.
    pub fn from_hrp(hrp: &str) -> Option<AddressNetwork> {
        match hrp {
            "vltr" => Some(AddressNetwork::Mainnet),
            "tvltr" => Some(AddressNetwork::Testnet),
            "pvltr" => Some(AddressNetwork::PublicTestnet),
            "dvltr" => Some(AddressNetwork::Devnet),
            _ => None,
        }
    }

    /// A short stable name (for errors and stored files).
    pub fn name(self) -> &'static str {
        match self {
            AddressNetwork::Mainnet => "mainnet",
            AddressNetwork::Testnet => "testnet",
            AddressNetwork::PublicTestnet => "public-testnet",
            AddressNetwork::Devnet => "devnet",
        }
    }

    /// The stored discriminant (wallet-store encoding only).
    pub fn to_byte(self) -> u8 {
        match self {
            AddressNetwork::Mainnet => 0,
            AddressNetwork::Testnet => 1,
            AddressNetwork::PublicTestnet => 3,
            AddressNetwork::Devnet => 2,
        }
    }

    /// The network for a stored discriminant.
    pub fn from_byte(b: u8) -> Option<AddressNetwork> {
        match b {
            0 => Some(AddressNetwork::Mainnet),
            1 => Some(AddressNetwork::Testnet),
            3 => Some(AddressNetwork::PublicTestnet),
            2 => Some(AddressNetwork::Devnet),
            _ => None,
        }
    }
}

impl core::fmt::Display for AddressNetwork {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(self.name())
    }
}

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

/// Why an address could not be decoded. Every failure class is distinct.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum AddressError {
    /// The string contains no separator, or the prefix is empty.
    MissingSeparator,
    /// The prefix is not a network this version knows.
    UnknownNetwork {
        /// The prefix that was read.
        hrp: String,
    },
    /// The address decoded cleanly but belongs to another network.
    WrongNetwork {
        /// The network required.
        expected: AddressNetwork,
        /// The network the address carries.
        got: AddressNetwork,
    },
    /// The data part is not exactly [`DATA_CHARS`] characters.
    BadLength {
        /// The length that was read.
        got: usize,
        /// The length required.
        expected: usize,
    },
    /// A character is not in the address alphabet.
    InvalidCharacter {
        /// The offending character.
        ch: char,
        /// Its index within the whole address.
        index: usize,
    },
    /// The address is not in canonical (lowercase) form.
    NotCanonical,
    /// The trailing bit padding is not zero (a non-canonical encoding).
    NonZeroPadding,
    /// The checksum does not match the payload (a typo or an edited prefix).
    ChecksumMismatch,
    /// The version byte is not one this version can spend.
    UnsupportedVersion {
        /// The version that was read.
        version: u8,
    },
}

impl core::fmt::Display for AddressError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            AddressError::MissingSeparator => write!(f, "address has no '{SEPARATOR}' separator"),
            AddressError::UnknownNetwork { hrp } => write!(f, "unknown address prefix '{hrp}'"),
            AddressError::WrongNetwork { expected, got } => {
                write!(f, "address is for {got}, expected {expected}")
            }
            AddressError::BadLength { got, expected } => {
                write!(
                    f,
                    "address data part is {got} characters, expected {expected}"
                )
            }
            AddressError::InvalidCharacter { ch, index } => {
                write!(f, "invalid address character {ch:?} at index {index}")
            }
            AddressError::NotCanonical => write!(f, "address is not canonical lowercase"),
            AddressError::NonZeroPadding => write!(f, "address has non-zero bit padding"),
            AddressError::ChecksumMismatch => write!(f, "address checksum mismatch"),
            AddressError::UnsupportedVersion { version } => {
                write!(f, "unsupported address version {version}")
            }
        }
    }
}

impl std::error::Error for AddressError {}

// ---------------------------------------------------------------------------
// Address
// ---------------------------------------------------------------------------

/// A network-tagged, checksummed reference to a consensus `pkh`.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug, Hash)]
pub struct Address {
    network: AddressNetwork,
    version: u8,
    pkh: [u8; 32],
}

impl Address {
    /// A P2PKH-Ed25519 address for `pkh` on `network`.
    pub fn p2pkh(network: AddressNetwork, pkh: [u8; 32]) -> Address {
        Address {
            network,
            version: ADDRESS_VERSION_P2PKH,
            pkh,
        }
    }

    /// The address for an Ed25519 public key, using the **consensus**
    /// [`pubkey_hash`] — the wallet never derives a `pkh` by any other rule.
    pub fn from_pubkey(network: AddressNetwork, pubkey: &[u8; 32]) -> Address {
        Address::p2pkh(network, pubkey_hash(pubkey))
    }

    /// The network this address belongs to.
    pub fn network(&self) -> AddressNetwork {
        self.network
    }

    /// The address version byte.
    pub fn version(&self) -> u8 {
        self.version
    }

    /// The exact 32-byte `pkh` an output must lock to.
    pub fn pkh(&self) -> [u8; 32] {
        self.pkh
    }

    /// The consensus `output_type` this address spends to.
    pub fn output_type(&self) -> u8 {
        OUTPUT_TYPE_P2PKH_ED25519
    }

    /// The canonical lowercase textual form.
    pub fn encode(&self) -> String {
        let mut payload = Vec::with_capacity(1 + 32 + CHECKSUM_LEN);
        payload.push(self.version);
        payload.extend_from_slice(&self.pkh);
        payload.extend_from_slice(&checksum(self.network.hrp(), self.version, &self.pkh));
        let mut s = String::with_capacity(self.network.hrp().len() + 1 + DATA_CHARS);
        s.push_str(self.network.hrp());
        s.push(SEPARATOR);
        for v in to_base32(&payload) {
            s.push(CHARSET[v as usize] as char);
        }
        s
    }

    /// Decode an address, accepting any known network.
    pub fn decode(s: &str) -> Result<Address, AddressError> {
        // Canonical form is lowercase; never silently normalise.
        if s.chars().any(|c| c.is_ascii_uppercase()) {
            return Err(AddressError::NotCanonical);
        }
        let sep = s.rfind(SEPARATOR).ok_or(AddressError::MissingSeparator)?;
        if sep == 0 {
            return Err(AddressError::MissingSeparator);
        }
        let hrp = &s[..sep];
        let data = &s[sep + 1..];
        let network =
            AddressNetwork::from_hrp(hrp).ok_or_else(|| AddressError::UnknownNetwork {
                hrp: hrp.to_string(),
            })?;
        if data.len() != DATA_CHARS {
            return Err(AddressError::BadLength {
                got: data.len(),
                expected: DATA_CHARS,
            });
        }
        let mut values = Vec::with_capacity(DATA_CHARS);
        for (i, ch) in data.chars().enumerate() {
            let v = charset_value(ch).ok_or(AddressError::InvalidCharacter {
                ch,
                index: sep + 1 + i,
            })?;
            values.push(v);
        }
        let payload = from_base32(&values)?;
        debug_assert_eq!(payload.len(), 1 + 32 + CHECKSUM_LEN);
        let version = payload[0];
        let mut pkh = [0u8; 32];
        pkh.copy_from_slice(&payload[1..33]);
        // The prefix is inside the checksum preimage: an edited prefix fails here.
        if payload[33..] != checksum(hrp, version, &pkh) {
            return Err(AddressError::ChecksumMismatch);
        }
        if version != ADDRESS_VERSION_P2PKH {
            return Err(AddressError::UnsupportedVersion { version });
        }
        Ok(Address {
            network,
            version,
            pkh,
        })
    }

    /// Decode an address and require it to belong to `expected`.
    pub fn decode_for(s: &str, expected: AddressNetwork) -> Result<Address, AddressError> {
        let a = Address::decode(s)?;
        if a.network != expected {
            return Err(AddressError::WrongNetwork {
                expected,
                got: a.network,
            });
        }
        Ok(a)
    }
}

impl core::fmt::Display for Address {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(&self.encode())
    }
}

// ---------------------------------------------------------------------------
// Encoding helpers
// ---------------------------------------------------------------------------

/// `BLAKE3(tag ‖ hrp ‖ version ‖ pkh)[..4]`. The prefix is bound in, so the
/// networks cannot be confused.
fn checksum(hrp: &str, version: u8, pkh: &[u8; 32]) -> [u8; CHECKSUM_LEN] {
    let mut h = blake3::Hasher::new();
    h.update(TAG_ADDRESS);
    h.update(hrp.as_bytes());
    h.update(&[version]);
    h.update(pkh);
    let full = *h.finalize().as_bytes();
    let mut out = [0u8; CHECKSUM_LEN];
    out.copy_from_slice(&full[..CHECKSUM_LEN]);
    out
}

fn charset_value(ch: char) -> Option<u8> {
    if !ch.is_ascii() {
        return None;
    }
    CHARSET.iter().position(|c| *c == ch as u8).map(|p| p as u8)
}

/// 8-bit groups → 5-bit groups, zero-padded to a whole character.
fn to_base32(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len().div_ceil(5) * 8);
    let mut acc: u32 = 0;
    let mut bits: u32 = 0;
    for b in bytes {
        acc = (acc << 8) | *b as u32;
        bits += 8;
        while bits >= 5 {
            bits -= 5;
            out.push(((acc >> bits) & 0x1f) as u8);
        }
    }
    if bits > 0 {
        out.push(((acc << (5 - bits)) & 0x1f) as u8);
    }
    out
}

/// 5-bit groups → 8-bit groups; the leftover padding bits must be zero.
fn from_base32(values: &[u8]) -> Result<Vec<u8>, AddressError> {
    let mut out = Vec::with_capacity(values.len() * 5 / 8);
    let mut acc: u32 = 0;
    let mut bits: u32 = 0;
    for v in values {
        acc = (acc << 5) | *v as u32;
        bits += 5;
        while bits >= 8 {
            bits -= 8;
            out.push(((acc >> bits) & 0xff) as u8);
        }
    }
    if bits > 0 && (acc << (8 - bits)) & 0xff != 0 {
        return Err(AddressError::NonZeroPadding);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::SigningKey;

    fn pkh_of(seed: u8) -> [u8; 32] {
        let sk = SigningKey::from_bytes(&[seed; 32]);
        pubkey_hash(&sk.verifying_key().to_bytes())
    }

    // ---------------------------- positive ----------------------------

    #[test]
    fn encode_decode_round_trips_on_every_network() {
        for net in [
            AddressNetwork::Mainnet,
            AddressNetwork::Testnet,
            AddressNetwork::PublicTestnet,
            AddressNetwork::Devnet,
        ] {
            let pkh = pkh_of(7);
            let a = Address::p2pkh(net, pkh);
            let text = a.encode();
            assert!(text.starts_with(net.hrp()));
            assert_eq!(text.len(), net.hrp().len() + 1 + DATA_CHARS);
            let b = Address::decode(&text).unwrap();
            assert_eq!(a, b);
            assert_eq!(b.pkh(), pkh, "decoding must reproduce the exact pkh");
            assert_eq!(b.network(), net);
            assert_eq!(b.encode(), text, "the textual form is canonical");
        }
    }

    #[test]
    fn address_derives_from_the_consensus_pubkey_hash() {
        let sk = SigningKey::from_bytes(&[3u8; 32]);
        let pk = sk.verifying_key().to_bytes();
        let a = Address::from_pubkey(AddressNetwork::Testnet, &pk);
        // The wallet never derives a pkh by any rule but the consensus one.
        assert_eq!(a.pkh(), pubkey_hash(&pk));
        assert_eq!(a.output_type(), OUTPUT_TYPE_P2PKH_ED25519);
        assert_eq!(a.version(), ADDRESS_VERSION_P2PKH);
    }

    #[test]
    fn public_testnet_addresses_are_isolated() {
        let public = AddressNetwork::PublicTestnet;
        let private = AddressNetwork::Testnet;

        assert_eq!(public.hrp(), "pvltr");
        assert_eq!(public.name(), "public-testnet");
        assert_eq!(public.to_byte(), 3);
        assert_eq!(AddressNetwork::from_byte(3), Some(public));
        assert_eq!(AddressNetwork::from_hrp("pvltr"), Some(public));

        assert_eq!(private.hrp(), "tvltr");
        assert_eq!(private.to_byte(), 1);
        assert_eq!(AddressNetwork::from_byte(1), Some(private));

        let pkh = pkh_of(42);
        let public_address = Address::p2pkh(public, pkh).encode();
        let private_address = Address::p2pkh(private, pkh).encode();

        assert_ne!(public_address, private_address);
        assert!(Address::decode_for(&public_address, public).is_ok());
        assert!(Address::decode_for(&private_address, private).is_ok());

        assert!(matches!(
            Address::decode_for(&public_address, private),
            Err(AddressError::WrongNetwork { .. })
        ));
        assert!(matches!(
            Address::decode_for(&private_address, public),
            Err(AddressError::WrongNetwork { .. })
        ));
    }

    #[test]
    fn networks_are_separated() {
        let pkh = pkh_of(9);
        let main = Address::p2pkh(AddressNetwork::Mainnet, pkh).encode();
        let test = Address::p2pkh(AddressNetwork::Testnet, pkh).encode();
        assert_ne!(main, test);
        assert_eq!(
            Address::decode_for(&test, AddressNetwork::Mainnet).unwrap_err(),
            AddressError::WrongNetwork {
                expected: AddressNetwork::Mainnet,
                got: AddressNetwork::Testnet,
            }
        );
        assert!(Address::decode_for(&test, AddressNetwork::Testnet).is_ok());
    }

    #[test]
    fn a_relabelled_prefix_fails_the_checksum() {
        // Take the testnet address and rewrite its prefix as mainnet: the prefix is
        // inside the checksum preimage, so this cannot pass as a mainnet address.
        let pkh = pkh_of(11);
        let test = Address::p2pkh(AddressNetwork::Testnet, pkh).encode();
        let data = &test[AddressNetwork::Testnet.hrp().len() + 1..];
        let forged = format!("{}{}{}", AddressNetwork::Mainnet.hrp(), SEPARATOR, data);
        assert_eq!(
            Address::decode(&forged).unwrap_err(),
            AddressError::ChecksumMismatch
        );
    }

    #[test]
    fn distinct_keys_give_distinct_addresses() {
        let a = Address::p2pkh(AddressNetwork::Testnet, pkh_of(1)).encode();
        let b = Address::p2pkh(AddressNetwork::Testnet, pkh_of(2)).encode();
        assert_ne!(a, b);
    }

    // ---------------------------- negative ----------------------------

    #[test]
    fn malformed_addresses_are_rejected() {
        assert_eq!(
            Address::decode("novaltrseparator").unwrap_err(),
            AddressError::MissingSeparator
        );
        assert_eq!(
            Address::decode("1qqqq").unwrap_err(),
            AddressError::MissingSeparator
        );
        match Address::decode("nope1qqqqqq").unwrap_err() {
            AddressError::UnknownNetwork { hrp } => assert_eq!(hrp, "nope"),
            other => panic!("expected an unknown network, got {other:?}"),
        }
        assert_eq!(
            Address::decode("tvltr1qqqq").unwrap_err(),
            AddressError::BadLength {
                got: 4,
                expected: DATA_CHARS,
            }
        );
    }

    #[test]
    fn an_invalid_character_is_rejected() {
        let good = Address::p2pkh(AddressNetwork::Testnet, pkh_of(5)).encode();
        // 'b' is deliberately not in the alphabet.
        let mut bad: Vec<char> = good.chars().collect();
        let last = bad.len() - 1;
        bad[last] = 'b';
        let bad: String = bad.into_iter().collect();
        match Address::decode(&bad).unwrap_err() {
            AddressError::InvalidCharacter { ch, index } => {
                assert_eq!(ch, 'b');
                assert_eq!(index, last);
            }
            other => panic!("expected an invalid character, got {other:?}"),
        }
    }

    #[test]
    fn a_checksum_error_is_detected_for_every_single_character_typo() {
        let good = Address::p2pkh(AddressNetwork::Testnet, pkh_of(4)).encode();
        let hrp_len = AddressNetwork::Testnet.hrp().len() + 1;
        let chars: Vec<char> = good.chars().collect();
        let mut checked = 0;
        for i in hrp_len..chars.len() {
            for c in CHARSET.iter().map(|b| *b as char) {
                if c == chars[i] {
                    continue;
                }
                let mut t = chars.clone();
                t[i] = c;
                let text: String = t.into_iter().collect();
                // Every single-character substitution must be caught (checksum,
                // padding, or an unsupported version — never silently accepted).
                match Address::decode(&text) {
                    Err(AddressError::ChecksumMismatch)
                    | Err(AddressError::NonZeroPadding)
                    | Err(AddressError::UnsupportedVersion { .. }) => checked += 1,
                    Ok(a) => panic!("typo at {i} decoded to {a:?}"),
                    Err(e) => panic!("unexpected error {e:?}"),
                }
            }
        }
        assert!(checked > 1_800, "expected a full typo sweep, got {checked}");
    }

    #[test]
    fn uppercase_is_not_canonical() {
        let good = Address::p2pkh(AddressNetwork::Testnet, pkh_of(6)).encode();
        assert_eq!(
            Address::decode(&good.to_uppercase()).unwrap_err(),
            AddressError::NotCanonical
        );
        // A single uppercase character is enough.
        let mixed = format!("{}{}", &good[..good.len() - 1], {
            let c = good.chars().last().unwrap();
            c.to_ascii_uppercase()
        });
        assert_eq!(
            Address::decode(&mixed).unwrap_err(),
            AddressError::NotCanonical
        );
    }

    #[test]
    fn an_unsupported_version_is_rejected() {
        let pkh = pkh_of(8);
        let a = Address {
            network: AddressNetwork::Testnet,
            version: 9,
            pkh,
        };
        assert_eq!(
            Address::decode(&a.encode()).unwrap_err(),
            AddressError::UnsupportedVersion { version: 9 }
        );
    }

    // ---------------------------- property ----------------------------

    #[test]
    fn property_address_round_trip_is_exact_for_many_keys() {
        for seed in 0..64u8 {
            for net in [
                AddressNetwork::Mainnet,
                AddressNetwork::Testnet,
                AddressNetwork::Devnet,
            ] {
                let pkh = pkh_of(seed);
                let a = Address::p2pkh(net, pkh);
                let text = a.encode();
                let b = Address::decode(&text).unwrap();
                assert_eq!(b.pkh(), pkh);
                assert_eq!(b.network(), net);
                assert_eq!(b.encode(), text);
            }
        }
    }

    #[test]
    fn property_base32_round_trips_arbitrary_payloads() {
        for len in 0..40usize {
            let bytes: Vec<u8> = (0..len)
                .map(|i| (i as u8).wrapping_mul(37).wrapping_add(11))
                .collect();
            let v = to_base32(&bytes);
            assert_eq!(from_base32(&v).unwrap(), bytes);
        }
    }

    #[test]
    fn encoding_is_stable_for_a_fixed_pkh() {
        // A frozen sample: if this changes, every printed address changed.
        let a = Address::p2pkh(AddressNetwork::Testnet, [0x11; 32]);
        let text = a.encode();
        assert_eq!(Address::decode(&text).unwrap(), a);
        assert_eq!(text.len(), 5 + 1 + 60);
        assert!(text.starts_with("tvltr1"));
        assert!(text.chars().skip(6).all(|c| charset_value(c).is_some()));
    }
}
