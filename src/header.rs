//! Canonical block-header serialization (`docs/consensus/Genesis-Definition-v1.md`
//! §3–§4, PRE-LAUNCH FROZEN).
//!
//! A header is a **fixed 92-byte** byte string with the exact layout below. All
//! integers are little-endian; the two hashes are raw internal-order 32-byte
//! values. There is **no version field**, no variable-length field, and no
//! `serde`/native-struct serialization — the bytes are produced only by
//! [`CanonicalHeader::serialize`] and consumed only by
//! [`CanonicalHeader::deserialize`].
//!
//! ```text
//! offset  size  field
//! 0       8     height       u64 little-endian
//! 8       32    prev_hash    32 bytes, internal order
//! 40      32    merkle_root  32 bytes, internal order
//! 72      8     timestamp    u64 little-endian
//! 80      4     nbits        u32 little-endian
//! 84      8     nonce        u64 little-endian
//! 92            (total length)
//! ```

/// The exact serialized length of a canonical header, in bytes.
pub const HEADER_LEN: usize = 92;

const OFF_HEIGHT: usize = 0;
const OFF_PREV_HASH: usize = 8;
const OFF_MERKLE_ROOT: usize = 40;
const OFF_TIMESTAMP: usize = 72;
const OFF_NBITS: usize = 80;
const OFF_NONCE: usize = 84;

/// A canonical block header (the six consensus-identity fields).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct CanonicalHeader {
    /// Chain position (genesis is 0).
    pub height: u64,
    /// Parent identity, internal byte order (genesis: 32 zero bytes).
    pub prev_hash: [u8; 32],
    /// Transaction commitment, internal byte order (genesis: 32 zero bytes).
    pub merkle_root: [u8; 32],
    /// Unix seconds, UTC, no leap seconds.
    pub timestamp: u64,
    /// Compact target (§5).
    pub nbits: u32,
    /// Proof-of-work counter.
    pub nonce: u64,
}

/// Why a byte string is not a canonical header.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum HeaderError {
    /// The input was not exactly [`HEADER_LEN`] bytes. A canonical header has
    /// exactly one valid encoding, so any other length is rejected.
    WrongLength { got: usize },
}

impl core::fmt::Display for HeaderError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            HeaderError::WrongLength { got } => {
                write!(f, "header must be {HEADER_LEN} bytes, got {got}")
            }
        }
    }
}

impl std::error::Error for HeaderError {}

impl CanonicalHeader {
    /// Serialize to the fixed 92-byte canonical form.
    pub fn serialize(&self) -> [u8; HEADER_LEN] {
        let mut out = [0u8; HEADER_LEN];
        out[OFF_HEIGHT..OFF_HEIGHT + 8].copy_from_slice(&self.height.to_le_bytes());
        out[OFF_PREV_HASH..OFF_PREV_HASH + 32].copy_from_slice(&self.prev_hash);
        out[OFF_MERKLE_ROOT..OFF_MERKLE_ROOT + 32].copy_from_slice(&self.merkle_root);
        out[OFF_TIMESTAMP..OFF_TIMESTAMP + 8].copy_from_slice(&self.timestamp.to_le_bytes());
        out[OFF_NBITS..OFF_NBITS + 4].copy_from_slice(&self.nbits.to_le_bytes());
        out[OFF_NONCE..OFF_NONCE + 8].copy_from_slice(&self.nonce.to_le_bytes());
        out
    }

    /// Parse a canonical 92-byte header. Returns [`HeaderError::WrongLength`] for
    /// any other length. Panic-free: after the length check every field read is
    /// a fixed-size copy, so no fallible conversion is used.
    pub fn deserialize(bytes: &[u8]) -> Result<CanonicalHeader, HeaderError> {
        if bytes.len() != HEADER_LEN {
            return Err(HeaderError::WrongLength { got: bytes.len() });
        }
        let mut h = [0u8; 8];
        h.copy_from_slice(&bytes[OFF_HEIGHT..OFF_HEIGHT + 8]);
        let mut prev_hash = [0u8; 32];
        prev_hash.copy_from_slice(&bytes[OFF_PREV_HASH..OFF_PREV_HASH + 32]);
        let mut merkle_root = [0u8; 32];
        merkle_root.copy_from_slice(&bytes[OFF_MERKLE_ROOT..OFF_MERKLE_ROOT + 32]);
        let mut t = [0u8; 8];
        t.copy_from_slice(&bytes[OFF_TIMESTAMP..OFF_TIMESTAMP + 8]);
        let mut nb = [0u8; 4];
        nb.copy_from_slice(&bytes[OFF_NBITS..OFF_NBITS + 4]);
        let mut n = [0u8; 8];
        n.copy_from_slice(&bytes[OFF_NONCE..OFF_NONCE + 8]);
        Ok(CanonicalHeader {
            height: u64::from_le_bytes(h),
            prev_hash,
            merkle_root,
            timestamp: u64::from_le_bytes(t),
            nbits: u32::from_le_bytes(nb),
            nonce: u64::from_le_bytes(n),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> CanonicalHeader {
        let mut prev = [0u8; 32];
        let mut merk = [0u8; 32];
        for i in 0..32 {
            prev[i] = i as u8;
            merk[i] = (255 - i) as u8;
        }
        CanonicalHeader {
            height: 0x0102_0304_0506_0708,
            prev_hash: prev,
            merkle_root: merk,
            timestamp: 0x1122_3344_5566_7788,
            nbits: 0x1F08_0000,
            nonce: 0xA1A2_A3A4_A5A6_A7A8,
        }
    }

    #[test]
    fn length_is_exactly_92() {
        assert_eq!(HEADER_LEN, 92);
        assert_eq!(sample().serialize().len(), 92);
    }

    #[test]
    fn round_trip_is_identity() {
        let h = sample();
        let bytes = h.serialize();
        assert_eq!(CanonicalHeader::deserialize(&bytes), Ok(h));
    }

    #[test]
    fn field_offsets_and_little_endian() {
        let h = sample();
        let b = h.serialize();
        // height at 0..8, little-endian.
        assert_eq!(&b[0..8], &h.height.to_le_bytes());
        assert_eq!(b[0], 0x08, "LE low byte of height first");
        // prev_hash at 8..40 (raw internal order, not reversed).
        assert_eq!(&b[8..40], &h.prev_hash);
        // merkle_root at 40..72.
        assert_eq!(&b[40..72], &h.merkle_root);
        // timestamp at 72..80, LE.
        assert_eq!(&b[72..80], &h.timestamp.to_le_bytes());
        // nbits at 80..84, LE: 0x1F080000 -> 00 00 08 1f.
        assert_eq!(&b[80..84], &[0x00, 0x00, 0x08, 0x1f]);
        // nonce at 84..92, LE.
        assert_eq!(&b[84..92], &h.nonce.to_le_bytes());
    }

    #[test]
    fn deserialize_rejects_wrong_length() {
        assert_eq!(
            CanonicalHeader::deserialize(&[0u8; 91]),
            Err(HeaderError::WrongLength { got: 91 })
        );
        assert_eq!(
            CanonicalHeader::deserialize(&[0u8; 93]),
            Err(HeaderError::WrongLength { got: 93 })
        );
        assert_eq!(
            CanonicalHeader::deserialize(&[]),
            Err(HeaderError::WrongLength { got: 0 })
        );
    }

    #[test]
    fn hashes_are_not_byte_reversed() {
        let mut h = sample();
        h.prev_hash = [0u8; 32];
        h.prev_hash[0] = 0xAB; // most significant internal byte
        let b = h.serialize();
        assert_eq!(b[8], 0xAB, "prev_hash[0] serialized first, no reversal");
        assert_eq!(b[39], 0x00, "prev_hash[31] serialized last");
    }
}
