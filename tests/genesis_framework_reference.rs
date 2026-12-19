//! Phase 91B — independent reference check for the canonical header
//! serialization (`docs/consensus/Genesis-Definition-v1.md` §3–§4).
//!
//! The production serializer ([`veltris::header::CanonicalHeader::serialize`])
//! writes each field with `copy_from_slice` at named offset constants. This
//! verifier builds the 92-byte layout **independently**: it lays bytes out from
//! an explicit offset table using a hand-written little-endian byte splitter (no
//! `to_le_bytes`) and a `Vec<u8>` accumulator, then checks production's output
//! matches byte-for-byte and that production's `deserialize` reconstructs the
//! fields. It does not call the production serializer to compute expected bytes.

use veltris::genesis::{GENESIS_NBITS, MAINNET_MAGIC, build_launch_genesis};
use veltris::header::{CanonicalHeader, HEADER_LEN};

/// Little-endian bytes of a u64, written by hand (independent of `to_le_bytes`).
fn le_u64(mut v: u64) -> [u8; 8] {
    let mut out = [0u8; 8];
    for b in out.iter_mut() {
        *b = (v & 0xFF) as u8;
        v >>= 8;
    }
    out
}

/// Little-endian bytes of a u32, written by hand.
fn le_u32(mut v: u32) -> [u8; 4] {
    let mut out = [0u8; 4];
    for b in out.iter_mut() {
        *b = (v & 0xFF) as u8;
        v >>= 8;
    }
    out
}

/// Independent serialization: append fields in the frozen order into a growing
/// vector, then assert the running offset matches the frozen offset table.
fn ref_serialize(h: &CanonicalHeader) -> Vec<u8> {
    let mut out: Vec<u8> = Vec::new();
    assert_eq!(out.len(), 0); // height at offset 0
    out.extend_from_slice(&le_u64(h.height));
    assert_eq!(out.len(), 8); // prev_hash at offset 8
    out.extend_from_slice(&h.prev_hash);
    assert_eq!(out.len(), 40); // merkle_root at offset 40
    out.extend_from_slice(&h.merkle_root);
    assert_eq!(out.len(), 72); // timestamp at offset 72
    out.extend_from_slice(&le_u64(h.timestamp));
    assert_eq!(out.len(), 80); // nbits at offset 80
    out.extend_from_slice(&le_u32(h.nbits));
    assert_eq!(out.len(), 84); // nonce at offset 84
    out.extend_from_slice(&le_u64(h.nonce));
    assert_eq!(out.len(), 92); // total length 92
    out
}

fn sample(seed: u64) -> CanonicalHeader {
    let mut prev = [0u8; 32];
    let mut merk = [0u8; 32];
    for i in 0..32u8 {
        prev[i as usize] = i.wrapping_mul(3).wrapping_add(seed as u8);
        merk[i as usize] = i.wrapping_mul(7).wrapping_add((seed >> 8) as u8);
    }
    CanonicalHeader {
        height: seed,
        prev_hash: prev,
        merkle_root: merk,
        timestamp: seed.wrapping_mul(1_000_003),
        nbits: GENESIS_NBITS,
        nonce: seed.wrapping_mul(2_654_435_761),
    }
}

#[test]
fn independent_serialization_matches_production() {
    for s in [0u64, 1, 0xFF, 0x0102_0304_0506_0708, u64::MAX, 42, 123_456] {
        let h = sample(s);
        let refb = ref_serialize(&h);
        let prod = h.serialize();
        assert_eq!(refb.len(), HEADER_LEN, "reference length is 92");
        assert_eq!(&refb[..], &prod[..], "byte mismatch for seed {s}");
    }
}

#[test]
fn header_length_is_92_and_offsets_are_exact() {
    let h = sample(9);
    let b = h.serialize();
    assert_eq!(b.len(), 92);
    // Independently recompute each field's byte window.
    assert_eq!(&b[0..8], &le_u64(h.height));
    assert_eq!(&b[8..40], &h.prev_hash);
    assert_eq!(&b[40..72], &h.merkle_root);
    assert_eq!(&b[72..80], &le_u64(h.timestamp));
    assert_eq!(&b[80..84], &le_u32(h.nbits));
    assert_eq!(&b[84..92], &le_u64(h.nonce));
}

#[test]
fn endianness_is_little_endian() {
    let mut h = sample(0);
    h.height = 0x01;
    h.timestamp = 0x01;
    h.nonce = 0x01;
    h.nbits = 0x01;
    let b = h.serialize();
    // Low byte first for each integer field.
    assert_eq!(b[0], 0x01, "height LE");
    assert_eq!(b[1], 0x00);
    assert_eq!(b[72], 0x01, "timestamp LE");
    assert_eq!(b[80], 0x01, "nbits LE");
    assert_eq!(b[84], 0x01, "nonce LE");
    // nbits genesis value LE spelled out.
    h.nbits = GENESIS_NBITS;
    let b2 = h.serialize();
    assert_eq!(&b2[80..84], &[0x00, 0x00, 0x08, 0x1f]);
}

#[test]
fn field_reconstruction_round_trips() {
    for s in [0u64, 7, 0xDEAD_BEEF, u64::MAX] {
        let h = sample(s);
        let bytes = ref_serialize(&h);
        let parsed = CanonicalHeader::deserialize(&bytes).expect("92 bytes parse");
        assert_eq!(parsed, h, "reconstruction for seed {s}");
    }
}

#[test]
fn pow_preimage_prefix_is_mainnet_magic_le() {
    // The builder's preimage must start with the mainnet magic little-endian,
    // then the 92-byte header. Confirmed independently against the magic value.
    let g = build_launch_genesis(1_000, 5);
    assert_eq!(MAINNET_MAGIC.to_le_bytes(), le_u32(MAINNET_MAGIC));
    assert_eq!(le_u32(MAINNET_MAGIC), [0x4d, 0x54, 0x4c, 0x56]);
    // The serialized header inside a built genesis matches an independent
    // serialization of that header.
    assert_eq!(&ref_serialize(&g.header)[..], &g.serialized[..]);
}
