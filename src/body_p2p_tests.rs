// Integration tests for the block-body networking layer (Phase 110).
// Included from body_p2p.rs via `include!`, so `super::*` items are in scope.

use super::*;
use crate::asert::asert_next_target;
use crate::block_body::{Transaction, TxOutput};
use crate::compact_target::{decode_compact_target, encode_compact_target};
use crate::econ_block::block_subsidy;
use crate::econ_chain::{EconomicChainConfig, HeaderBodyStatus};
use crate::frozen_chain::GenesisSpec;
use crate::pow_compare::hash_meets_target;
use crate::types::median_time_past;
use crate::u256::U256;
use crate::utxo::UtxoSet;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

const MAGIC: u32 = 0x5445_5354; // "TEST"
const POW_LIMIT: U256 = U256::pow2(255);
const T0: u64 = 1_700_000_000;
const SUBSIDY0: u64 = 10_000_000_000;

fn cheap() -> VeltrisHashParams {
    VeltrisHashParams::new(64 * 1024, 256)
}

fn grind_genesis() -> CanonicalHeader {
    let nbits = encode_compact_target(U256::pow2(254)).unwrap();
    let target = decode_compact_target(nbits, POW_LIMIT).unwrap();
    let mut nonce = 0u64;
    loop {
        let h = CanonicalHeader {
            height: 0,
            prev_hash: [0u8; 32],
            merkle_root: [0u8; 32],
            timestamp: T0,
            nbits,
            nonce,
        };
        if hash_meets_target(&header_pow_hash(MAGIC, &h.serialize(), &cheap()), target) {
            return h;
        }
        nonce += 1;
    }
}

fn spec() -> GenesisSpec {
    GenesisSpec::from_header(grind_genesis(), MAGIC, POW_LIMIT, cheap()).unwrap()
}

fn config() -> EconomicChainConfig {
    EconomicChainConfig {
        spec: spec(),
        network_name: "test".into(),
        chain_id: MAGIC,
        pow_limit: POW_LIMIT,
        genesis_utxos: UtxoSet::new(),
    }
}

fn tmp(tag: &str) -> PathBuf {
    static N: AtomicU64 = AtomicU64::new(0);
    let dir = std::env::temp_dir().join(format!(
        "vltr_bodyp2p_{tag}_{}_{}",
        std::process::id(),
        N.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::create_dir_all(&dir);
    dir
}

fn coinbase_body(height: u64, tag: u8) -> BlockBody {
    let mut t = [0u8; 24];
    t[0] = tag;
    t[1] = height as u8;
    BlockBody {
        transactions: vec![Transaction::new_coinbase(
            height,
            t,
            vec![TxOutput {
                amount: block_subsidy(height),
                output_type: 0,
                pkh: [0xC0; 32],
            }],
        )],
    }
}

/// A deterministic block miner over a branch. Cloning it forks the branch.
#[derive(Clone)]
struct Miner {
    spec: GenesisSpec,
    headers: Vec<CanonicalHeader>,
    hashes: Vec<HeaderId>,
}

impl Miner {
    fn new() -> Miner {
        let s = spec();
        let g = s.header();
        let gh = header_pow_hash(MAGIC, &g.serialize(), s.pow_params());
        Miner {
            spec: s,
            headers: vec![g],
            hashes: vec![gh],
        }
    }
    fn tip_hash(&self) -> HeaderId {
        *self.hashes.last().unwrap()
    }
    fn next_with_body(&mut self, body: &BlockBody) -> (Vec<u8>, HeaderId) {
        let parent = *self.headers.last().unwrap();
        let height = parent.height + 1;
        let ts: Vec<u64> = self.headers.iter().map(|h| h.timestamp).collect();
        let mtp = median_time_past(&ts);
        let anchor = self.spec.params().anchor();
        let expected = asert_next_target(
            anchor.target,
            anchor.height,
            anchor.time,
            parent.height,
            mtp as i64,
            POW_LIMIT,
        );
        let nbits = encode_compact_target(expected).unwrap();
        let target = decode_compact_target(nbits, POW_LIMIT).unwrap();
        let timestamp = T0 + 600 * height;
        let merkle = body.merkle_root();
        let mut nonce = 0u64;
        let ser = loop {
            let h = CanonicalHeader {
                height,
                prev_hash: self.tip_hash(),
                merkle_root: merkle,
                timestamp,
                nbits,
                nonce,
            };
            let s = h.serialize();
            if hash_meets_target(&header_pow_hash(MAGIC, &s, self.spec.pow_params()), target) {
                break s;
            }
            nonce += 1;
        };
        let header = CanonicalHeader::deserialize(&ser).unwrap();
        let hash = header_pow_hash(MAGIC, &ser, self.spec.pow_params());
        self.headers.push(header);
        self.hashes.push(hash);
        (ser.to_vec(), hash)
    }
    fn next(&mut self, tag: u8) -> (Vec<u8>, BlockBody, HeaderId) {
        let height = self.headers.last().unwrap().height + 1;
        let body = coinbase_body(height, tag);
        let (ser, hash) = self.next_with_body(&body);
        (ser, body, hash)
    }
}

fn open(dir: &std::path::Path) -> EconomicChain {
    EconomicChain::open(config(), dir).unwrap()
}

// ============================ wire format ============================

fn sample_header_and_body() -> ([u8; HEADER_LEN], BlockBody) {
    let body = coinbase_body(1, 1);
    let header = CanonicalHeader {
        height: 1,
        prev_hash: [3u8; 32],
        merkle_root: body.merkle_root(),
        timestamp: T0 + 600,
        nbits: 0x0100_0000,
        nonce: 42,
    };
    (header.serialize(), body)
}

#[test]
fn wire_round_trips_every_message() {
    let (hdr, body) = sample_header_and_body();
    let msgs = [
        Message::InventoryBodies(vec![[1u8; 32], [2u8; 32]]),
        Message::RequestBodies(vec![[9u8; 32]]),
        Message::BlockBody {
            header: hdr,
            body: body.serialize(),
        },
        Message::BodyNotFound(vec![[7u8; 32]]),
        Message::RejectBody {
            code: RejectCode::Malformed,
            reason: "x".into(),
        },
        Message::BodyAnnouncement([5u8; 32]),
    ];
    for m in &msgs {
        assert_eq!(encode_message(m), encode_message(m), "deterministic");
        assert_eq!(&decode_message(&encode_message(m)).unwrap(), m);
    }
}

#[test]
fn wire_rejects_malformed_frames() {
    let good = encode_message(&Message::BodyAnnouncement([1u8; 32]));
    let mut m = good.clone();
    m[0] = b'X';
    assert_eq!(decode_message(&m), Err(WireError::BadFrameMagic));
    assert_eq!(
        decode_message(&good[..good.len() - 1]),
        Err(WireError::Truncated)
    );
    let mut t = good.clone();
    t.push(0);
    assert_eq!(decode_message(&t), Err(WireError::TrailingBytes));
    let mut c = good.clone();
    let n = c.len();
    c[n - 1] ^= 0xFF;
    assert_eq!(decode_message(&c), Err(WireError::BadCrc));
}

#[test]
fn wire_rejects_oversized_and_unknown_and_bounds() {
    let huge = vec![0u8; MAX_MESSAGE_SIZE + 1];
    assert_eq!(decode_message(&huge), Err(WireError::Oversized));
    // unknown type tag
    let mut frame = FRAME_MAGIC.to_vec();
    frame.push(77);
    frame.extend_from_slice(&0u32.to_le_bytes());
    let crc = crc32c(&frame[4..]);
    frame.extend_from_slice(&crc.to_le_bytes());
    assert_eq!(decode_message(&frame), Err(WireError::UnknownMessageType(77)));
    // too many hashes
    let many = vec![[0u8; 32]; MAX_HASHES_PER_MSG + 1];
    assert_eq!(
        decode_message(&encode_message(&Message::InventoryBodies(many))),
        Err(WireError::TooManyHashes)
    );
}

#[test]
fn wire_crc32c_known_vector() {
    assert_eq!(crc32c(b"123456789"), 0xE306_9283);
}

// ============================ server / respond ============================

#[test]
fn server_answers_inventory_and_request_and_notfound() {
    let dir = tmp("srv");
    let mut server = open(&dir);
    let mut m = Miner::new();
    let (h, b, hash) = m.next(1);
    server.connect_block(&h, b.clone()).unwrap();

    // Inventory lists the served body.
    let inv = respond(&server, &Message::InventoryBodies(Vec::new()));
    assert_eq!(inv, Message::InventoryBodies(vec![hash]));
    // Request returns the body + header.
    let got = respond(&server, &Message::RequestBodies(vec![hash]));
    match got {
        Message::BlockBody { header, body } => {
            assert_eq!(header, CanonicalHeader::deserialize(&h).unwrap().serialize());
            assert_eq!(BlockBody::deserialize(&body).unwrap(), b);
        }
        other => panic!("expected BlockBody, got {other:?}"),
    }
    // Unknown hash → not found.
    assert_eq!(
        respond(&server, &Message::RequestBodies(vec![[0xEE; 32]])),
        Message::BodyNotFound(vec![[0xEE; 32]])
    );
    // Unexpected request → reject.
    assert!(matches!(
        respond(&server, &Message::BodyAnnouncement([1u8; 32])),
        Message::RejectBody { code: RejectCode::Unexpected, .. }
    ));
    // Undecodable bytes → reject(Malformed) via respond_bytes.
    let resp = respond_bytes(&server, b"garbage");
    assert!(matches!(
        decode_message(&resp).unwrap(),
        Message::RejectBody { code: RejectCode::Malformed, .. }
    ));
    let _ = std::fs::remove_dir_all(&dir);
}

// ============================ downloader unit ============================

/// Mine `n` blocks, add only their HEADERS to `chain`, and return (hash, body).
fn add_headers(chain: &mut EconomicChain, m: &mut Miner, n: u64) -> Vec<(HeaderId, BlockBody)> {
    let mut out = Vec::new();
    for _ in 0..n {
        let (ser, body, hash) = m.next(1);
        chain.add_header(&ser).unwrap();
        out.push((hash, body));
    }
    out
}

#[test]
fn dedup_skips_persisted_inflight_and_orphan() {
    let dir = tmp("dedup");
    let mut chain = open(&dir);
    let mut m = Miner::new();
    let blocks = add_headers(&mut chain, &mut m, 2);
    let mut dl = BodyDownloader::for_chain(&chain, DownloadOpts::testing());
    dl.note_available(1, blocks[0].0);
    dl.note_available(1, blocks[1].0);

    // First plan requests both (max_inflight = 2).
    let plan = dl.plan_requests(&chain);
    assert_eq!(plan.len(), 2);
    // Re-planning requests nothing (both in-flight now).
    assert!(dl.plan_requests(&chain).is_empty());
    assert!(dl.is_downloading(&blocks[0].0));

    // Deliver block 0 → advances; it is now persisted → never re-requested.
    let hdr0 = chain.header_by_hash(&blocks[0].0).unwrap().serialize();
    dl.deliver(&mut chain, &hdr0, &blocks[0].1.serialize()).unwrap();
    assert!(chain.has_persisted_body(&blocks[0].0));
    assert!(!dl.is_downloading(&blocks[0].0));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn outstanding_requests_are_bounded() {
    let dir = tmp("bound");
    let mut chain = open(&dir);
    let mut m = Miner::new();
    let blocks = add_headers(&mut chain, &mut m, 5);
    let mut dl = BodyDownloader::for_chain(&chain, DownloadOpts::testing()); // max_inflight = 2
    for (h, _) in &blocks {
        dl.note_available(1, *h);
    }
    let plan = dl.plan_requests(&chain);
    assert_eq!(plan.len(), 2, "bounded by max_inflight");
    assert_eq!(dl.inflight_count(), 2);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn timeout_retries_with_another_peer() {
    let dir = tmp("timeout");
    let mut chain = open(&dir);
    let mut m = Miner::new();
    let blocks = add_headers(&mut chain, &mut m, 1);
    let hash = blocks[0].0;
    let mut dl = BodyDownloader::for_chain(&chain, DownloadOpts::testing());
    dl.note_available(1, hash);
    dl.note_available(2, hash);

    let plan = dl.plan_requests(&chain);
    assert_eq!(plan[0].peer, 1, "lowest-id peer first");
    // Time passes → the request times out.
    let expired = dl.on_tick(dl.tick() + DownloadOpts::testing().request_timeout);
    assert_eq!(expired, vec![(hash, BodyNetError::Timeout(hash))]);
    assert!(!dl.is_downloading(&hash));
    // Re-plan now picks peer 2 (peer 1 is marked failed for this hash).
    let plan2 = dl.plan_requests(&chain);
    assert_eq!(plan2[0].peer, 2);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn peer_disconnect_cancels_inflight_and_frees_it() {
    let dir = tmp("disc");
    let mut chain = open(&dir);
    let mut m = Miner::new();
    let blocks = add_headers(&mut chain, &mut m, 1);
    let hash = blocks[0].0;
    let mut dl = BodyDownloader::for_chain(&chain, DownloadOpts::testing());
    dl.note_available(1, hash);
    dl.plan_requests(&chain);
    assert!(dl.is_downloading(&hash));
    let cancelled = dl.on_disconnect(1);
    assert_eq!(cancelled, vec![hash]);
    assert!(!dl.is_downloading(&hash));
    // With no peers left, planning yields nothing.
    assert!(dl.plan_requests(&chain).is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn not_found_frees_the_slot() {
    let dir = tmp("nf");
    let mut chain = open(&dir);
    let mut m = Miner::new();
    let blocks = add_headers(&mut chain, &mut m, 1);
    let hash = blocks[0].0;
    let mut dl = BodyDownloader::for_chain(&chain, DownloadOpts::testing());
    dl.note_available(1, hash);
    dl.plan_requests(&chain);
    assert_eq!(dl.on_not_found(&hash), BodyNetError::MissingBody(hash));
    assert!(!dl.is_downloading(&hash));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn orphan_body_waits_for_header_then_places() {
    let dir = tmp("orphan");
    let mut chain = open(&dir);
    let mut m = Miner::new();
    // Mine a block but do NOT add its header yet.
    let (ser, body, hash) = m.next(1);
    let mut dl = BodyDownloader::for_chain(&chain, DownloadOpts::testing());

    // Delivering the body before the header buffers it as an orphan.
    assert_eq!(
        dl.deliver(&mut chain, &ser, &body.serialize()).unwrap(),
        DeliverOutcome::Orphan
    );
    assert!(dl.has_orphan(&hash));
    assert_eq!(chain.economic_tip().height, 0);

    // The header arrives (via header sync); retrying the orphan places it.
    chain.add_header(&ser).unwrap();
    let placed = dl.retry_orphans(&mut chain);
    assert_eq!(placed.len(), 1);
    assert_eq!(placed[0].0, hash);
    assert_eq!(placed[0].1, Ok(DeliverOutcome::Advanced { new_height: 1 }));
    assert!(!dl.has_orphan(&hash));
    assert_eq!(chain.economic_tip().height, 1);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn duplicate_arrival_is_harmless() {
    let dir = tmp("duparr");
    let mut chain = open(&dir);
    let mut m = Miner::new();
    let blocks = add_headers(&mut chain, &mut m, 1);
    let hash = blocks[0].0;
    let hdr = chain.header_by_hash(&hash).unwrap().serialize();
    let mut dl = BodyDownloader::for_chain(&chain, DownloadOpts::testing());
    assert_eq!(
        dl.deliver(&mut chain, &hdr, &blocks[0].1.serialize()).unwrap(),
        DeliverOutcome::Advanced { new_height: 1 }
    );
    // Second delivery of the same body is a harmless Duplicate.
    assert_eq!(
        dl.deliver(&mut chain, &hdr, &blocks[0].1.serialize()).unwrap(),
        DeliverOutcome::Duplicate
    );
    assert_eq!(chain.persisted_body_count(), 1);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn deliver_rejects_bad_payload_wrong_merkle_and_wrong_header() {
    let dir = tmp("badpay");
    let mut chain = open(&dir);
    let mut m = Miner::new();
    let blocks = add_headers(&mut chain, &mut m, 1);
    let hash = blocks[0].0;
    let hdr = chain.header_by_hash(&hash).unwrap().serialize();
    let mut dl = BodyDownloader::for_chain(&chain, DownloadOpts::testing());

    // Malformed body bytes.
    assert!(matches!(
        dl.deliver(&mut chain, &hdr, b"not a body"),
        Err(BodyNetError::MalformedPayload(_))
    ));
    // A valid but wrong body (different Merkle root) for this header.
    let wrong = coinbase_body(1, 99);
    assert!(matches!(
        dl.deliver(&mut chain, &hdr, &wrong.serialize()),
        Err(BodyNetError::MerkleMismatch { .. })
    ));
    // Wrong header bytes (not 92 bytes).
    assert_eq!(
        dl.deliver(&mut chain, &[0u8; 10], &blocks[0].1.serialize()),
        Err(BodyNetError::WrongHeader)
    );
    // Economics did not advance.
    assert_eq!(chain.economic_tip().height, 0);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn deliver_rejects_economically_invalid_body() {
    let dir = tmp("econinvalid");
    let mut chain = open(&dir);
    let mut m = Miner::new();
    // A coinbase that over-claims: header valid (§17), body economically invalid.
    let bad_body = BlockBody {
        transactions: vec![Transaction::new_coinbase(
            1,
            [7u8; 24],
            vec![TxOutput {
                amount: SUBSIDY0 + 1,
                output_type: 0,
                pkh: [0xC0; 32],
            }],
        )],
    };
    let (ser, _hash) = m.next_with_body(&bad_body);
    chain.add_header(&ser).unwrap();
    let mut dl = BodyDownloader::for_chain(&chain, DownloadOpts::testing());
    assert!(matches!(
        dl.deliver(&mut chain, &ser, &bad_body.serialize()),
        Err(BodyNetError::EconomicallyInvalid(_))
    ));
    assert_eq!(chain.economic_tip().height, 0);
    let _ = std::fs::remove_dir_all(&dir);
}

// ============================ end-to-end sync ============================

/// Build a server node on a coinbase-only chain of `n` blocks (bodies persisted).
fn server_with_chain(dir: &std::path::Path, n: u64, tag: u8) -> (EconomicChain, Vec<HeaderId>) {
    let mut server = open(dir);
    let mut m = Miner::new();
    let mut hashes = Vec::new();
    for _ in 0..n {
        let (h, b, hash) = m.next(tag);
        server.connect_block(&h, b).unwrap();
        hashes.push(hash);
    }
    (server, hashes)
}

#[test]
fn e2e_announce_request_receive_persist_and_advance() {
    let sdir = tmp("e2e_srv");
    let ldir = tmp("e2e_loc");
    let (server, _) = server_with_chain(&sdir, 5, 1);

    // Local knows the headers (header-synced) but no bodies yet.
    let mut local = open(&ldir);
    let mut m = Miner::new();
    add_headers(&mut local, &mut m, 5);
    assert_eq!(local.economic_tip().height, 0);

    let report = sync_bodies_in_process(&mut local, &server, DownloadOpts::testing());
    assert_eq!(report.advanced_to, 5);
    assert!(!report.reorged);
    assert_eq!(local.economic_tip().height, 5);
    assert_eq!(local.economic_tip().cumulative_issuance, 5 * SUBSIDY0);
    local.verify_replay().unwrap();
    let _ = std::fs::remove_dir_all(&sdir);
    let _ = std::fs::remove_dir_all(&ldir);
}

#[test]
fn e2e_restart_keeps_persisted_bodies_and_resyncs_noop() {
    let sdir = tmp("e2e_rs_srv");
    let ldir = tmp("e2e_rs_loc");
    let (server, _) = server_with_chain(&sdir, 4, 1);
    {
        let mut local = open(&ldir);
        let mut m = Miner::new();
        add_headers(&mut local, &mut m, 4);
        sync_bodies_in_process(&mut local, &server, DownloadOpts::testing());
        assert_eq!(local.economic_tip().height, 4);
    } // restart

    // Reopen: bodies persisted, height retained without re-supply.
    let mut local = open(&ldir);
    assert_eq!(local.economic_tip().height, 4);
    local.verify_replay().unwrap();
    // Re-syncing is a no-op (everything already present).
    let report = sync_bodies_in_process(&mut local, &server, DownloadOpts::testing());
    assert_eq!(report.delivered, 0);
    assert_eq!(local.economic_tip().height, 4);
    let _ = std::fs::remove_dir_all(&sdir);
    let _ = std::fs::remove_dir_all(&ldir);
}

#[test]
fn e2e_late_and_out_of_order_arrival_still_advances() {
    let ldir = tmp("e2e_late");
    let mut local = open(&ldir);
    let mut m = Miner::new();
    let blocks = add_headers(&mut local, &mut m, 4);
    let mut dl = BodyDownloader::for_chain(&local, DownloadOpts::default());

    // Deliver bodies in reverse height order; economics only advances once the gap
    // fills, but the final state reaches the full height.
    for (hash, body) in blocks.iter().rev() {
        let hdr = local.header_by_hash(hash).unwrap().serialize();
        dl.deliver(&mut local, &hdr, &body.serialize()).unwrap();
    }
    assert_eq!(local.economic_tip().height, 4);
    local.verify_replay().unwrap();
    let _ = std::fs::remove_dir_all(&ldir);
}

#[test]
fn e2e_multiple_peers_serve_bodies() {
    let s1 = tmp("mp_s1");
    let s2 = tmp("mp_s2");
    let ldir = tmp("mp_loc");
    let (server1, _) = server_with_chain(&s1, 3, 1);
    let (server2, _) = server_with_chain(&s2, 3, 1); // identical deterministic chain

    let mut local = open(&ldir);
    let mut m = Miner::new();
    let blocks = add_headers(&mut local, &mut m, 3);
    let mut dl = BodyDownloader::for_chain(&local, DownloadOpts::testing());
    // Both peers advertise every body.
    for (h, _) in &blocks {
        dl.note_available(1, *h);
        dl.note_available(2, *h);
    }
    // Drive a manual multi-peer download: plan, fetch from whichever peer, deliver.
    let providers = [&server1, &server2];
    let mut guard = 0;
    while local.economic_tip().height < 3 && guard < 50 {
        guard += 1;
        let plan = dl.plan_requests(&local);
        if plan.is_empty() {
            break;
        }
        for req in plan {
            let provider = providers[(req.peer as usize - 1) % 2];
            let (header, body) = provider.provider_get_block(&req.hash).unwrap();
            dl.deliver(&mut local, &header.serialize(), &body.serialize())
                .unwrap();
        }
    }
    assert_eq!(local.economic_tip().height, 3);
    local.verify_replay().unwrap();
    let _ = std::fs::remove_dir_all(&s1);
    let _ = std::fs::remove_dir_all(&s2);
    let _ = std::fs::remove_dir_all(&ldir);
}

#[test]
fn e2e_heavier_branch_bodies_trigger_automatic_reorg() {
    let sdir = tmp("reorg_srv");
    let ldir = tmp("reorg_loc");
    // Server is ON the heavier branch B (3 blocks), so it persists+serves B's bodies.
    let mut server = open(&sdir);
    let mut b = Miner::new();
    let mut b_headers = Vec::new();
    for _ in 0..3 {
        let (h, body, hash) = b.next(2);
        server.connect_block(&h, body).unwrap();
        b_headers.push((h, hash));
    }
    let b_tip = b.tip_hash();

    // Local is on branch A (2 blocks) and knows B's HEADERS (header-synced) but not
    // B's bodies.
    let mut local = open(&ldir);
    let mut a = Miner::new();
    for _ in 0..2 {
        let (h, body, _) = a.next(1);
        local.connect_block(&h, body).unwrap();
    }
    assert_eq!(local.economic_tip().height, 2);
    for (h, _) in &b_headers {
        local.add_header(h).unwrap();
    }

    // Body-sync from the server: downloading B's bodies completes the heavier branch,
    // and EconomicChain reorganizes automatically.
    let report = sync_bodies_in_process(&mut local, &server, DownloadOpts::testing());
    assert!(report.reorged, "a heavier complete branch must reorg");
    assert_eq!(local.economic_tip().height, 3);
    assert_eq!(local.economic_tip().hash, b_tip);
    local.verify_replay().unwrap();
    let _ = std::fs::remove_dir_all(&sdir);
    let _ = std::fs::remove_dir_all(&ldir);
}

// ============================ property tests ============================

#[test]
fn property_each_body_stored_once() {
    let sdir = tmp("prop_once_s");
    let ldir = tmp("prop_once_l");
    let (server, _) = server_with_chain(&sdir, 4, 1);
    let mut local = open(&ldir);
    let mut m = Miner::new();
    add_headers(&mut local, &mut m, 4);
    // Sync twice; the second sync stores nothing new.
    sync_bodies_in_process(&mut local, &server, DownloadOpts::testing());
    let after_first = local.persisted_body_count();
    sync_bodies_in_process(&mut local, &server, DownloadOpts::testing());
    assert_eq!(local.persisted_body_count(), after_first);
    assert_eq!(after_first, 4);
    let _ = std::fs::remove_dir_all(&sdir);
    let _ = std::fs::remove_dir_all(&ldir);
}

#[test]
fn property_every_valid_body_eventually_advances_when_headers_exist() {
    for n in 1..=5u64 {
        let sdir = tmp(&format!("prop_adv_s{n}"));
        let ldir = tmp(&format!("prop_adv_l{n}"));
        let (server, _) = server_with_chain(&sdir, n, 1);
        let mut local = open(&ldir);
        let mut m = Miner::new();
        add_headers(&mut local, &mut m, n);
        sync_bodies_in_process(&mut local, &server, DownloadOpts::testing());
        assert_eq!(local.economic_tip().height, n);
        local.verify_replay().unwrap();
        let _ = std::fs::remove_dir_all(&sdir);
        let _ = std::fs::remove_dir_all(&ldir);
    }
}

#[test]
fn property_duplicate_announcements_are_harmless() {
    let dir = tmp("prop_dupann");
    let mut chain = open(&dir);
    let mut m = Miner::new();
    let blocks = add_headers(&mut chain, &mut m, 1);
    let mut dl = BodyDownloader::for_chain(&chain, DownloadOpts::default());
    // Announce the same (peer, hash) many times.
    for _ in 0..10 {
        dl.note_available(1, blocks[0].0);
    }
    // Still exactly one request is planned.
    assert_eq!(dl.plan_requests(&chain).len(), 1);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn property_arrival_order_independent() {
    // Two locals fed identical bodies in opposite orders reach the same state.
    let d1 = tmp("order_a");
    let d2 = tmp("order_b");
    let mut c1 = open(&d1);
    let mut c2 = open(&d2);
    let mut m1 = Miner::new();
    let mut m2 = Miner::new();
    let blocks1 = add_headers(&mut c1, &mut m1, 4);
    let blocks2 = add_headers(&mut c2, &mut m2, 4); // identical deterministic blocks

    let mut dl1 = BodyDownloader::for_chain(&c1, DownloadOpts::default());
    for (hash, body) in blocks1.iter() {
        let hdr = c1.header_by_hash(hash).unwrap().serialize();
        dl1.deliver(&mut c1, &hdr, &body.serialize()).unwrap();
    }
    let mut dl2 = BodyDownloader::for_chain(&c2, DownloadOpts::default());
    for (hash, body) in blocks2.iter().rev() {
        let hdr = c2.header_by_hash(hash).unwrap().serialize();
        dl2.deliver(&mut c2, &hdr, &body.serialize()).unwrap();
    }
    assert_eq!(c1.economic_tip().height, c2.economic_tip().height);
    assert_eq!(
        c1.economic_tip().utxo_commitment,
        c2.economic_tip().utxo_commitment
    );
    assert_eq!(c1.economic_tip().hash, c2.economic_tip().hash);
    let _ = std::fs::remove_dir_all(&d1);
    let _ = std::fs::remove_dir_all(&d2);
}

#[test]
fn property_restart_is_deterministic() {
    let sdir = tmp("prop_restart_s");
    let ldir = tmp("prop_restart_l");
    let (server, _) = server_with_chain(&sdir, 5, 1);
    let commitment;
    {
        let mut local = open(&ldir);
        let mut m = Miner::new();
        add_headers(&mut local, &mut m, 5);
        sync_bodies_in_process(&mut local, &server, DownloadOpts::testing());
        commitment = local.economic_tip().utxo_commitment;
    }
    // Reopen deterministically to the same tip.
    let local = open(&ldir);
    assert_eq!(local.economic_tip().height, 5);
    assert_eq!(local.economic_tip().utxo_commitment, commitment);
    let _ = std::fs::remove_dir_all(&sdir);
    let _ = std::fs::remove_dir_all(&ldir);
}

// ============================ regression ============================

#[test]
fn regression_networking_matches_direct_connect() {
    // A chain built by networking has the identical economic tip to one built by
    // direct connect_block — networking changes no economics.
    let ndir = tmp("reg_net");
    let ddir = tmp("reg_direct");

    // Networked build.
    let sdir = tmp("reg_srv");
    let (server, _) = server_with_chain(&sdir, 4, 1);
    let mut net = open(&ndir);
    let mut mn = Miner::new();
    add_headers(&mut net, &mut mn, 4);
    sync_bodies_in_process(&mut net, &server, DownloadOpts::testing());

    // Direct build.
    let mut direct = open(&ddir);
    let mut md = Miner::new();
    for _ in 0..4 {
        let (h, b, _) = md.next(1);
        direct.connect_block(&h, b).unwrap();
    }

    assert_eq!(net.economic_tip().height, direct.economic_tip().height);
    assert_eq!(
        net.economic_tip().utxo_commitment,
        direct.economic_tip().utxo_commitment
    );
    assert_eq!(net.economic_tip().hash, direct.economic_tip().hash);
    assert_eq!(
        net.economic_tip().cumulative_issuance,
        direct.economic_tip().cumulative_issuance
    );
    // Block-body Merkle commitment is unchanged (serialization untouched).
    let body = coinbase_body(1, 1);
    assert_eq!(
        body.merkle_root(),
        Miner::new().next(1).1.merkle_root(),
        "serialization/Merkle unchanged"
    );
    // Status of a synced block is Active.
    let synced_tip = net.economic_tip().hash;
    assert_eq!(net.block_status(&synced_tip), Some(HeaderBodyStatus::Active));
    let _ = std::fs::remove_dir_all(&ndir);
    let _ = std::fs::remove_dir_all(&ddir);
    let _ = std::fs::remove_dir_all(&sdir);
}
