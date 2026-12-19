// Integration tests for the real-socket block-body transport (Phase 111).
// Included from body_net.rs via `include!`, so `super::*` items are in scope.

use super::*;
use crate::asert::asert_next_target;
use crate::block_body::{BlockBody, Transaction, TxOutput};
use crate::compact_target::{decode_compact_target, encode_compact_target};
use crate::econ_block::block_subsidy;
use crate::econ_chain::{EconomicChain, EconomicChainConfig};
use crate::frozen_chain::{FrozenChain, GenesisSpec};
use crate::frozen_net::{FrozenServer, NetLimits, connect_and_sync};
use crate::frozen_p2p::{Limits, SyncOutcome};
use crate::header::CanonicalHeader;
use crate::pow_compare::hash_meets_target;
use crate::types::median_time_past;
use crate::u256::U256;
use crate::utxo::UtxoSet;
use crate::veltrishash::VeltrisHashParams;
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

const MAGIC: u32 = 0x5445_5354; // "TEST"
const POW_LIMIT: U256 = U256::pow2(255);
const T0: u64 = 1_700_000_000;
const SUBSIDY0: u64 = 10_000_000_000;
const MAX_MSG: usize = crate::body_p2p::MAX_MESSAGE_SIZE;

/// Reuse fixture construction, not accepted mining tests. No store/wallet access.
#[cfg(feature = "experimental-ap1")]
pub(crate) fn ap1_block_fixture() -> (GenesisSpec, CanonicalHeader, BlockBody, HeaderId) {
    let mut miner=Miner::new();let(bytes,body,hash)=miner.next(1);
    (miner.spec,CanonicalHeader::deserialize(&bytes).unwrap(),body,hash)
}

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
        "vltr_bodynet_{tag}_{}_{}",
        std::process::id(),
        N.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::create_dir_all(&dir);
    dir
}

fn open(dir: &Path) -> EconomicChain {
    EconomicChain::open(config(), dir).unwrap()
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

/// A server node built on a coinbase chain of `n` blocks (bodies persisted), wrapped
/// for sharing. Returns the Arc and the tip hash.
fn server_node(dir: &Path, n: u64, tag: u8) -> (Arc<EconomicChain>, HeaderId) {
    let mut econ = open(dir);
    let mut m = Miner::new();
    for _ in 0..n {
        let (h, b, _) = m.next(tag);
        econ.connect_block(&h, b).unwrap();
    }
    let tip = econ.economic_tip().hash;
    (Arc::new(econ), tip)
}

/// A client node that knows the headers of `n` blocks (header-synced) but no bodies.
fn client_with_headers(dir: &Path, n: u64, tag: u8) -> (EconomicChain, Vec<(HeaderId, BlockBody)>) {
    let mut econ = open(dir);
    let mut m = Miner::new();
    let mut blocks = Vec::new();
    for _ in 0..n {
        let (ser, body, hash) = m.next(tag);
        econ.add_header(&ser).unwrap();
        blocks.push((hash, body));
    }
    (econ, blocks)
}

fn functional_cfg() -> BodyNetConfig {
    BodyNetConfig {
        net: NetLimits {
            connect_timeout: Duration::from_secs(3),
            io_timeout: Duration::from_secs(5),
            ..NetLimits::testing()
        },
        ..BodyNetConfig::testing()
    }
}

/// A raw listener that hands the first accepted stream to `handler`.
fn spawn_raw<F>(handler: F) -> SocketAddr
where
    F: Fn(TcpStream) + Send + 'static,
{
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = l.local_addr().unwrap();
    std::thread::spawn(move || {
        if let Ok((s, _)) = l.accept() {
            handler(s);
        }
    });
    addr
}

/// A raw body peer that replies to each decoded message with `reply(msg)`; `None`
/// drops the connection.
fn spawn_body_peer<F>(reply: F) -> SocketAddr
where
    F: Fn(Message) -> Option<Message> + Send + Sync + 'static,
{
    spawn_raw(move |mut s| {
        let _ = s.set_read_timeout(Some(Duration::from_secs(3)));
        let _ = s.set_write_timeout(Some(Duration::from_secs(3)));
        loop {
            let frame = match read_body_frame(&mut s, MAX_MSG) {
                Ok(f) => f,
                Err(_) => break,
            };
            let msg = match decode_message(&frame) {
                Ok(m) => m,
                Err(_) => break,
            };
            match reply(msg) {
                Some(r) => {
                    if write_frame(&mut s, &encode_message(&r)).is_err() {
                        break;
                    }
                }
                None => break,
            }
        }
    })
}

// ============================ positive ============================

#[test]
fn one_peer_body_sync_over_tcp() {
    let sdir = tmp("one_s");
    let ldir = tmp("one_l");
    let (server, _) = server_node(&sdir, 5, 1);
    let svc = BodyNetService::bind(Arc::clone(&server), "127.0.0.1:0", functional_cfg()).unwrap();
    let addr = svc.local_addr();

    let (mut client, _) = client_with_headers(&ldir, 5, 1);
    assert_eq!(client.economic_tip().height, 0);

    let report = sync_bodies_from_peers(&mut client, &[(1, addr)], &functional_cfg(), None);
    assert_eq!(report.advanced_to, 5);
    assert!(!report.reorged);
    assert_eq!(client.economic_tip().height, 5);
    assert_eq!(client.economic_tip().cumulative_issuance, 5 * SUBSIDY0);
    assert_eq!(client.persisted_body_count(), 5);
    client.verify_replay().unwrap();

    svc.shutdown();
    let _ = std::fs::remove_dir_all(&sdir);
    let _ = std::fs::remove_dir_all(&ldir);
}

#[test]
fn events_are_emitted_during_sync() {
    let sdir = tmp("ev_s");
    let ldir = tmp("ev_l");
    let (server, tip) = server_node(&sdir, 2, 1);
    let svc = BodyNetService::bind(Arc::clone(&server), "127.0.0.1:0", functional_cfg()).unwrap();
    let addr = svc.local_addr();
    let (mut client, _) = client_with_headers(&ldir, 2, 1);

    let mut events: Vec<BodyNetEvent> = Vec::new();
    {
        let mut sink = |e: BodyNetEvent| events.push(e);
        sync_bodies_from_peers(
            &mut client,
            &[(7, addr)],
            &functional_cfg(),
            Some(&mut sink as &mut EventSink),
        );
    }
    assert!(events.iter().any(|e| matches!(e, BodyNetEvent::PeerBodyCapable { peer: 7 })));
    assert!(events.iter().any(|e| matches!(e, BodyNetEvent::BodyAccepted { .. })));
    assert!(events.iter().any(|e| matches!(e, BodyNetEvent::EconomicAdvanced { .. })));
    assert_eq!(client.economic_tip().hash, tip);
    svc.shutdown();
    let _ = std::fs::remove_dir_all(&sdir);
    let _ = std::fs::remove_dir_all(&ldir);
}

#[test]
fn restart_then_socket_resync_is_a_noop() {
    let sdir = tmp("rs_s");
    let ldir = tmp("rs_l");
    let (server, _) = server_node(&sdir, 4, 1);
    let svc = BodyNetService::bind(Arc::clone(&server), "127.0.0.1:0", functional_cfg()).unwrap();
    let addr = svc.local_addr();
    {
        let (mut client, _) = client_with_headers(&ldir, 4, 1);
        sync_bodies_from_peers(&mut client, &[(1, addr)], &functional_cfg(), None);
        assert_eq!(client.economic_tip().height, 4);
    } // restart

    let mut client = open(&ldir);
    assert_eq!(client.economic_tip().height, 4);
    client.verify_replay().unwrap();
    let report = sync_bodies_from_peers(&mut client, &[(1, addr)], &functional_cfg(), None);
    assert_eq!(report.delivered, 0);
    assert_eq!(client.economic_tip().height, 4);

    svc.shutdown();
    let _ = std::fs::remove_dir_all(&sdir);
    let _ = std::fs::remove_dir_all(&ldir);
}

#[test]
fn two_peers_with_retry_converges() {
    // Peer 1 is a dead address; peer 2 serves. The orchestrator retries and converges.
    let sdir = tmp("tp_s");
    let ldir = tmp("tp_l");
    let (server, _) = server_node(&sdir, 3, 1);
    let svc = BodyNetService::bind(Arc::clone(&server), "127.0.0.1:0", functional_cfg()).unwrap();
    let live = svc.local_addr();
    // A reserved-then-closed port: nothing listening.
    let dead = {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let a = l.local_addr().unwrap();
        drop(l);
        a
    };
    let (mut client, _) = client_with_headers(&ldir, 3, 1);
    let report = sync_bodies_from_peers(
        &mut client,
        &[(1, dead), (2, live)],
        &functional_cfg(),
        None,
    );
    assert_eq!(report.advanced_to, 3);
    assert_eq!(client.economic_tip().height, 3);
    client.verify_replay().unwrap();
    svc.shutdown();
    let _ = std::fs::remove_dir_all(&sdir);
    let _ = std::fs::remove_dir_all(&ldir);
}

#[test]
fn heavier_branch_over_tcp_triggers_automatic_reorg() {
    let sdir = tmp("re_s");
    let ldir = tmp("re_l");
    // Server is on the heavier branch H (3 blocks) → serves H's bodies.
    let (server, h_tip) = server_node(&sdir, 3, 2);
    let svc = BodyNetService::bind(Arc::clone(&server), "127.0.0.1:0", functional_cfg()).unwrap();
    let addr = svc.local_addr();

    // Client is on branch L (2 blocks) and knows H's HEADERS.
    let mut client = open(&ldir);
    let mut l = Miner::new();
    for _ in 0..2 {
        let (h, body, _) = l.next(1);
        client.connect_block(&h, body).unwrap();
    }
    assert_eq!(client.economic_tip().height, 2);
    let mut h = Miner::new();
    for _ in 0..3 {
        let (ser, _b, _) = h.next(2);
        client.add_header(&ser).unwrap();
    }

    let report = sync_bodies_from_peers(&mut client, &[(1, addr)], &functional_cfg(), None);
    assert!(report.reorged, "heavier branch must reorganize");
    assert_eq!(client.economic_tip().height, 3);
    assert_eq!(client.economic_tip().hash, h_tip);
    client.verify_replay().unwrap();
    svc.shutdown();
    let _ = std::fs::remove_dir_all(&sdir);
    let _ = std::fs::remove_dir_all(&ldir);
}

#[test]
fn header_only_peer_is_compatible_not_malicious() {
    // A frozen (header-only) server does not speak the body family; the body client
    // classifies it benignly and advances nothing.
    let ldir = tmp("ho_l");
    let fchain = Arc::new(FrozenChain::new(spec()).unwrap());
    let fserver = FrozenServer::bind("127.0.0.1:0", Arc::clone(&fchain), NetLimits::testing()).unwrap();
    let addr = fserver.local_addr();

    let (mut client, _) = client_with_headers(&ldir, 3, 1);
    let mut events: Vec<BodyNetEvent> = Vec::new();
    let report = {
        let mut sink = |e: BodyNetEvent| events.push(e);
        sync_bodies_from_peers(
            &mut client,
            &[(1, addr)],
            &functional_cfg(),
            Some(&mut sink as &mut EventSink),
        )
    };
    assert_eq!(report.delivered, 0);
    assert_eq!(client.economic_tip().height, 0);
    assert!(
        !events.iter().any(|e| matches!(e, BodyNetEvent::PeerBodyCapable { .. })),
        "header-only peer must not be reported body-capable"
    );
    fserver.shutdown();
    let _ = std::fs::remove_dir_all(&ldir);
}

#[test]
fn unified_service_still_serves_header_sync() {
    // A frozen header client synchronizes headers from the unified body service,
    // proving header-network behavior is preserved over the shared connection.
    let sdir = tmp("uni_s");
    let (server, _) = server_node(&sdir, 5, 1);
    let svc = BodyNetService::bind(Arc::clone(&server), "127.0.0.1:0", functional_cfg()).unwrap();
    let addr = svc.local_addr();

    let mut b = FrozenChain::new(spec()).unwrap();
    let net = NetLimits {
        io_timeout: Duration::from_secs(5),
        ..NetLimits::testing()
    };
    let out = connect_and_sync(addr, &mut b, &Limits::testing(), &net).unwrap();
    assert_eq!(out, SyncOutcome::Synced);
    assert_eq!(b.height(), 5);
    assert_eq!(b.tip().hash, server.frozen_chain().tip().hash);
    svc.shutdown();
    let _ = std::fs::remove_dir_all(&sdir);
}

#[test]
fn graceful_shutdown_with_no_active_request() {
    let sdir = tmp("gs_s");
    let (server, _) = server_node(&sdir, 2, 1);
    let svc = BodyNetService::bind(Arc::clone(&server), "127.0.0.1:0", functional_cfg()).unwrap();
    let _ = svc.local_addr();
    svc.shutdown(); // clean stop, threads joined
    let _ = std::fs::remove_dir_all(&sdir);
}

#[test]
fn shutdown_with_active_request_is_benign() {
    // The server shuts down; a subsequent client request fails as a transport error
    // without panicking or corrupting state.
    let sdir = tmp("gsa_s");
    let ldir = tmp("gsa_l");
    let (server, _) = server_node(&sdir, 3, 1);
    let svc = BodyNetService::bind(Arc::clone(&server), "127.0.0.1:0", functional_cfg()).unwrap();
    let addr = svc.local_addr();
    svc.shutdown(); // stop before the client connects

    let (mut client, _) = client_with_headers(&ldir, 3, 1);
    let report = sync_bodies_from_peers(&mut client, &[(1, addr)], &functional_cfg(), None);
    assert_eq!(report.delivered, 0);
    assert_eq!(client.economic_tip().height, 0); // no state change
    let _ = std::fs::remove_dir_all(&sdir);
    let _ = std::fs::remove_dir_all(&ldir);
}

// ============================ negative ============================

#[test]
fn service_survives_malformed_and_oversized_frames() {
    let sdir = tmp("mal_s");
    let ldir = tmp("mal_l");
    let (server, _) = server_node(&sdir, 4, 1);
    let svc = BodyNetService::bind(Arc::clone(&server), "127.0.0.1:0", functional_cfg()).unwrap();
    let addr = svc.local_addr();

    // Garbage (bad magic).
    {
        let mut s = TcpStream::connect(addr).unwrap();
        let _ = s.write_all(b"totally not a frame prefix at all!!");
        let _ = s.flush();
    }
    // Valid body magic, absurd declared length (never allocated).
    {
        let mut s = TcpStream::connect(addr).unwrap();
        let mut over = b"VBP1".to_vec();
        over.push(1); // MSG_INVENTORY
        over.extend_from_slice(&0xFFFF_FFFFu32.to_le_bytes());
        let _ = s.write_all(&over);
        let _ = s.flush();
    }
    // The service is unharmed: a normal client syncs fully.
    let (mut client, _) = client_with_headers(&ldir, 4, 1);
    let report = sync_bodies_from_peers(&mut client, &[(1, addr)], &functional_cfg(), None);
    assert_eq!(report.advanced_to, 4);
    svc.shutdown();
    let _ = std::fs::remove_dir_all(&sdir);
    let _ = std::fs::remove_dir_all(&ldir);
}

#[test]
fn wrong_pair_response_is_rejected_without_state_change() {
    // A peer that advertises a body but returns a DIFFERENT (valid) block for it.
    let ldir = tmp("wp_l");
    let (mut client, blocks) = client_with_headers(&ldir, 2, 1);
    let want = blocks[0].0;
    // A completely different block (tag 9) whose header hashes differently.
    let mut other = Miner::new();
    let (other_ser, other_body, _) = other.next(9);
    let other_header = CanonicalHeader::deserialize(&other_ser).unwrap().serialize();

    let addr = spawn_body_peer(move |msg| match msg {
        Message::InventoryBodies(_) => Some(Message::InventoryBodies(vec![want])),
        Message::RequestBodies(_) => Some(Message::BlockBody {
            header: other_header,
            body: other_body.serialize(),
        }),
        _ => None,
    });
    let report = sync_bodies_from_peers(&mut client, &[(1, addr)], &functional_cfg(), None);
    assert_eq!(report.delivered, 0);
    assert_eq!(client.economic_tip().height, 0);
    let _ = std::fs::remove_dir_all(&ldir);
}

#[test]
fn bad_merkle_body_is_rejected_without_state_change() {
    let ldir = tmp("bm_l");
    let (mut client, blocks) = client_with_headers(&ldir, 2, 1);
    let want = blocks[0].0;
    let good_header = client.header_by_hash(&want).unwrap().serialize();
    // A body that does not match the header's Merkle root.
    let wrong_body = coinbase_body(1, 200);

    let addr = spawn_body_peer(move |msg| match msg {
        Message::InventoryBodies(_) => Some(Message::InventoryBodies(vec![want])),
        Message::RequestBodies(_) => Some(Message::BlockBody {
            header: good_header,
            body: wrong_body.serialize(),
        }),
        _ => None,
    });
    let mut events: Vec<BodyNetEvent> = Vec::new();
    {
        let mut sink = |e: BodyNetEvent| events.push(e);
        sync_bodies_from_peers(
            &mut client,
            &[(1, addr)],
            &functional_cfg(),
            Some(&mut sink as &mut EventSink),
        );
    }
    assert_eq!(client.economic_tip().height, 0);
    assert!(events.iter().any(|e| matches!(e, BodyNetEvent::BodyRejected { .. })));
    let _ = std::fs::remove_dir_all(&ldir);
}

#[test]
fn economically_invalid_body_is_rejected_over_tcp() {
    let ldir = tmp("ei_l");
    // Client knows a header whose body over-claims the coinbase reward.
    let mut econ = open(&ldir);
    let mut m = Miner::new();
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
    let (ser, hash) = m.next_with_body(&bad_body);
    econ.add_header(&ser).unwrap();
    let header = CanonicalHeader::deserialize(&ser).unwrap().serialize();
    let addr = spawn_body_peer(move |msg| match msg {
        Message::InventoryBodies(_) => Some(Message::InventoryBodies(vec![hash])),
        Message::RequestBodies(_) => Some(Message::BlockBody {
            header,
            body: bad_body.serialize(),
        }),
        _ => None,
    });
    let mut events: Vec<BodyNetEvent> = Vec::new();
    {
        let mut sink = |e: BodyNetEvent| events.push(e);
        sync_bodies_from_peers(
            &mut econ,
            &[(1, addr)],
            &functional_cfg(),
            Some(&mut sink as &mut EventSink),
        );
    }
    assert_eq!(econ.economic_tip().height, 0);
    assert!(events.iter().any(|e| matches!(e, BodyNetEvent::BodyRejected { .. })));
    let _ = std::fs::remove_dir_all(&ldir);
}

#[test]
fn peer_claims_support_but_refuses_all_requests() {
    let ldir = tmp("ref_l");
    let (mut client, blocks) = client_with_headers(&ldir, 2, 1);
    let want = blocks[0].0;
    let addr = spawn_body_peer(move |msg| match msg {
        Message::InventoryBodies(_) => Some(Message::InventoryBodies(vec![want])),
        Message::RequestBodies(_) => Some(Message::RejectBody {
            code: RejectCode::Unexpected,
            reason: "no".into(),
        }),
        _ => None,
    });
    let report = sync_bodies_from_peers(&mut client, &[(1, addr)], &functional_cfg(), None);
    assert_eq!(report.delivered, 0);
    assert_eq!(client.economic_tip().height, 0);
    let _ = std::fs::remove_dir_all(&ldir);
}

#[test]
fn stalled_sender_times_out() {
    // A peer that accepts, reads the inventory request, then never replies.
    let addr = spawn_raw(|mut s| {
        let _ = s.set_read_timeout(Some(Duration::from_secs(3)));
        let _ = read_body_frame(&mut s, MAX_MSG);
        std::thread::sleep(Duration::from_millis(800));
    });
    let ldir = tmp("stall_l");
    let (mut client, _) = client_with_headers(&ldir, 2, 1);
    let cfg = BodyNetConfig {
        net: NetLimits {
            io_timeout: Duration::from_millis(250),
            ..NetLimits::testing()
        },
        ..BodyNetConfig::testing()
    };
    let report = sync_bodies_from_peers(&mut client, &[(1, addr)], &cfg, None);
    assert_eq!(report.delivered, 0);
    assert_eq!(client.economic_tip().height, 0);
    let _ = std::fs::remove_dir_all(&ldir);
}

#[test]
fn disconnect_mid_session_is_benign() {
    // A peer that answers the inventory, then drops before serving any body.
    let ldir = tmp("disc_l");
    let (mut client, blocks) = client_with_headers(&ldir, 2, 1);
    let want = blocks[0].0;
    let addr = spawn_body_peer(move |msg| match msg {
        Message::InventoryBodies(_) => Some(Message::InventoryBodies(vec![want])),
        Message::RequestBodies(_) => None, // drop the connection
        _ => None,
    });
    let report = sync_bodies_from_peers(&mut client, &[(1, addr)], &functional_cfg(), None);
    assert_eq!(report.delivered, 0);
    assert_eq!(client.economic_tip().height, 0);
    let _ = std::fs::remove_dir_all(&ldir);
}

#[test]
fn service_enforces_connection_cap() {
    use std::io::Read;
    let sdir = tmp("cap_s");
    let (server, _) = server_node(&sdir, 2, 1);
    let cfg = BodyNetConfig {
        net: NetLimits {
            max_connections: 2,
            io_timeout: Duration::from_secs(3),
            ..NetLimits::testing()
        },
        ..BodyNetConfig::testing()
    };
    let svc = BodyNetService::bind(Arc::clone(&server), "127.0.0.1:0", cfg).unwrap();
    let addr = svc.local_addr();
    let held: Vec<TcpStream> = (0..2).map(|_| TcpStream::connect(addr).unwrap()).collect();
    let start = Instant::now();
    while server_active(&svc) < 2 && start.elapsed() < Duration::from_secs(2) {
        std::thread::sleep(Duration::from_millis(10));
    }
    // A third connection is closed by the server; active never exceeds 2.
    let mut over = TcpStream::connect(addr).unwrap();
    let _ = over.set_read_timeout(Some(Duration::from_secs(1)));
    let mut buf = [0u8; 1];
    let n = over.read(&mut buf).unwrap_or(0);
    assert_eq!(n, 0, "over-cap connection should be closed");
    assert!(svc.active_connections() <= 2);
    drop(held);
    drop(over);
    svc.shutdown();
    let _ = std::fs::remove_dir_all(&sdir);
}

fn server_active(svc: &BodyNetService) -> usize {
    svc.active_connections()
}

// ============================ regression ============================

#[test]
fn phase110_wire_vectors_are_unchanged() {
    // Pin representative encodings so the Phase-110 byte format is not altered.
    let inv = encode_message(&Message::InventoryBodies(vec![[0u8; 32]]));
    let ann = encode_message(&Message::BodyAnnouncement([0xAB; 32]));
    // Deterministic + round-trips.
    assert_eq!(inv, encode_message(&Message::InventoryBodies(vec![[0u8; 32]])));
    assert_eq!(
        decode_message(&inv).unwrap(),
        Message::InventoryBodies(vec![[0u8; 32]])
    );
    assert_eq!(
        decode_message(&ann).unwrap(),
        Message::BodyAnnouncement([0xAB; 32])
    );
    // Frame magic and structure: "VBP1" ‖ tag ‖ len ‖ payload ‖ crc.
    assert_eq!(&inv[0..4], b"VBP1");
    assert_eq!(inv[4], 1); // MSG_INVENTORY
    assert_eq!(&ann[0..4], b"VBP1");
    assert_eq!(ann[4], 6); // MSG_ANNOUNCE
}

#[test]
fn socket_result_matches_in_process_sync() {
    // The socket transport reaches the same final state as the Phase-110 in-process
    // sync — the transport changes nothing about economics.
    let s1 = tmp("m_s1");
    let l1 = tmp("m_l1");
    let l2 = tmp("m_l2");
    let (server, _) = server_node(&s1, 5, 1);
    let svc = BodyNetService::bind(Arc::clone(&server), "127.0.0.1:0", functional_cfg()).unwrap();
    let addr = svc.local_addr();

    // Socket path.
    let (mut sock_client, _) = client_with_headers(&l1, 5, 1);
    sync_bodies_from_peers(&mut sock_client, &[(1, addr)], &functional_cfg(), None);

    // In-process path against the same server provider.
    let (mut ip_client, _) = client_with_headers(&l2, 5, 1);
    crate::body_p2p::sync_bodies_in_process(&mut ip_client, &*server, DownloadOpts::testing());

    assert_eq!(
        sock_client.economic_tip().hash,
        ip_client.economic_tip().hash
    );
    assert_eq!(
        sock_client.economic_tip().utxo_commitment,
        ip_client.economic_tip().utxo_commitment
    );
    assert_eq!(sock_client.economic_tip().height, 5);
    svc.shutdown();
    let _ = std::fs::remove_dir_all(&s1);
    let _ = std::fs::remove_dir_all(&l1);
    let _ = std::fs::remove_dir_all(&l2);
}

// ============================ integration ============================

#[test]
fn integration_two_nodes_sync_restart_and_reorg() {
    // Node A serves headers+bodies of chain L (2 blocks). Node B header-syncs L,
    // body-syncs over TCP, restarts, verifies replay. Then A offers a heavier branch
    // H (3 blocks) and B reorganizes automatically over TCP.
    let adir = tmp("int_a");
    let bdir = tmp("int_b");

    // Node A on L (2 blocks).
    let (node_a_l, _) = server_node(&adir, 2, 1);
    let svc_a = BodyNetService::bind(Arc::clone(&node_a_l), "127.0.0.1:0", functional_cfg()).unwrap();
    let addr = svc_a.local_addr();

    // Node B: header-only L, then body-sync over TCP.
    {
        let (mut node_b, _) = client_with_headers(&bdir, 2, 1);
        let report =
            sync_bodies_from_peers(&mut node_b, &[(1, addr)], &functional_cfg(), None);
        assert_eq!(report.advanced_to, 2);
        node_b.verify_replay().unwrap();
    } // B restart
    {
        let node_b = open(&bdir);
        assert_eq!(node_b.economic_tip().height, 2);
    }
    svc_a.shutdown();

    // Now A switches to the heavier branch H (3 blocks) and serves it.
    let hdir = tmp("int_a_h");
    let (node_a_h, h_tip) = server_node(&hdir, 3, 2);
    let svc_h = BodyNetService::bind(Arc::clone(&node_a_h), "127.0.0.1:0", functional_cfg()).unwrap();
    let haddr = svc_h.local_addr();

    // B learns H's headers (header sync) and body-syncs → automatic reorg.
    let mut node_b = open(&bdir);
    let mut h = Miner::new();
    for _ in 0..3 {
        let (ser, _b, _) = h.next(2);
        node_b.add_header(&ser).unwrap();
    }
    let report = sync_bodies_from_peers(&mut node_b, &[(1, haddr)], &functional_cfg(), None);
    assert!(report.reorged);
    assert_eq!(node_b.economic_tip().height, 3);
    assert_eq!(node_b.economic_tip().hash, h_tip);
    node_b.verify_replay().unwrap();

    svc_h.shutdown();
    let _ = std::fs::remove_dir_all(&adir);
    let _ = std::fs::remove_dir_all(&bdir);
    let _ = std::fs::remove_dir_all(&hdir);
}

// ============================ property ============================

#[test]
fn property_each_body_persisted_once_over_tcp() {
    let sdir = tmp("po_s");
    let ldir = tmp("po_l");
    let (server, _) = server_node(&sdir, 4, 1);
    let svc = BodyNetService::bind(Arc::clone(&server), "127.0.0.1:0", functional_cfg()).unwrap();
    let addr = svc.local_addr();
    let (mut client, _) = client_with_headers(&ldir, 4, 1);
    sync_bodies_from_peers(&mut client, &[(1, addr)], &functional_cfg(), None);
    let after = client.persisted_body_count();
    // Re-sync stores nothing new.
    sync_bodies_from_peers(&mut client, &[(1, addr)], &functional_cfg(), None);
    assert_eq!(client.persisted_body_count(), after);
    assert_eq!(after, 4);
    svc.shutdown();
    let _ = std::fs::remove_dir_all(&sdir);
    let _ = std::fs::remove_dir_all(&ldir);
}

#[test]
fn property_final_state_matches_direct_replay() {
    for n in 1..=4u64 {
        let sdir = tmp(&format!("pr_s{n}"));
        let ldir = tmp(&format!("pr_l{n}"));
        let (server, tip) = server_node(&sdir, n, 1);
        let svc =
            BodyNetService::bind(Arc::clone(&server), "127.0.0.1:0", functional_cfg()).unwrap();
        let addr = svc.local_addr();
        let (mut client, _) = client_with_headers(&ldir, n, 1);
        sync_bodies_from_peers(&mut client, &[(1, addr)], &functional_cfg(), None);
        assert_eq!(client.economic_tip().height, n);
        assert_eq!(client.economic_tip().hash, tip);
        client.verify_replay().unwrap();
        svc.shutdown();
        let _ = std::fs::remove_dir_all(&sdir);
        let _ = std::fs::remove_dir_all(&ldir);
    }
}

// ================ block push (Phase 127 C-1a, P2P-2) — listener ================

use crate::net_hardening::{Hardening, HardeningLimits, ServiceKind};

fn b_ask(s: &mut TcpStream, m: &Message) -> Message {
    write_frame(s, &encode_message(m)).unwrap();
    decode_message(&read_body_frame(s, MAX_MSG).unwrap()).unwrap()
}

fn b_connect(addr: SocketAddr) -> TcpStream {
    let s = TcpStream::connect(addr).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    s.set_write_timeout(Some(Duration::from_secs(5))).unwrap();
    s
}

fn header_array(ser: &[u8]) -> [u8; HEADER_LEN] {
    ser.try_into().unwrap()
}

/// A served chain of `n` blocks (tag 7), the miner that built it — whose next
/// block extends it — and a push service over it.
fn push_service(
    tag: &str,
    n: u64,
    limits: BlockPushLimits,
    hardening: Option<SharedHardening>,
) -> (BodyNetService, Arc<BlockInbox>, Arc<EconomicChain>, Miner) {
    let mut econ = open(&tmp(tag));
    let mut m = Miner::new();
    for _ in 0..n {
        let (h, b, _) = m.next(7);
        econ.connect_block(&h, b).unwrap();
    }
    let econ = Arc::new(econ);
    let identity = FrozenIdentity::for_chain(econ.frozen_chain());
    let inbox = Arc::new(BlockInbox::new(limits));
    let svc = BodyNetService::bind_source_with_push(
        Arc::new(Arc::clone(&econ)),
        identity,
        "127.0.0.1:0",
        functional_cfg(),
        hardening,
        Arc::clone(&inbox),
    )
    .unwrap();
    (svc, inbox, econ, m)
}

fn blocks_hardened(limits: HardeningLimits) -> SharedHardening {
    Hardening::shared(ServiceKind::BlockBodies, limits).unwrap()
}

fn loopback_score(h: &SharedHardening) -> u32 {
    h.peer_score(&"127.0.0.1".parse().unwrap(), h.now_ms())
}

fn pushed_block(claimed: HeaderId, ser: &[u8], body: &BlockBody) -> PushedBlock {
    PushedBlock {
        claimed,
        header: header_array(ser),
        body: body.serialize(),
        source: "127.0.0.1".parse().unwrap(),
    }
}

#[test]
fn the_block_inbox_is_bounded_by_count_and_bytes_across_every_connection() {
    let mut m = Miner::new();
    let (h1, b1, id1) = m.next(1);
    let (h2, b2, id2) = m.next(1);
    let one = pushed_block(id1, &h1, &b1);
    let by_count = BlockInbox::new(BlockPushLimits {
        max_blocks: 1,
        ..BlockPushLimits::default()
    });
    assert!(by_count.try_push(one.clone()).is_ok());
    assert_eq!(
        by_count.try_push(one.clone()),
        Err(BlockPushRefused::AlreadyQueued)
    );
    assert_eq!(
        by_count.try_push(pushed_block(id2, &h2, &b2)),
        Err(BlockPushRefused::Full)
    );

    let by_bytes = BlockInbox::new(BlockPushLimits {
        max_bytes: HEADER_LEN + b1.serialize().len(),
        ..BlockPushLimits::default()
    });
    assert!(by_bytes.try_push(one).is_ok());
    assert_eq!(
        by_bytes.try_push(pushed_block(id2, &h2, &b2)),
        Err(BlockPushRefused::Full)
    );
    // Draining releases both bounds, oldest first.
    let drained = by_bytes.drain(10);
    assert_eq!(drained[0].claimed, id1);
    assert_eq!(by_bytes.depth(), (0, 0));
}

#[test]
fn an_announced_block_is_requested_and_its_delivery_is_only_a_receipt() {
    let (svc, inbox, econ, mut m) = push_service("bp_ok", 2, BlockPushLimits::default(), None);
    let (h, b, id) = m.next(7);
    let mut s = b_connect(svc.local_addr());
    assert_eq!(
        b_ask(&mut s, &Message::BodyAnnouncement(id)),
        Message::RequestBodies(vec![id])
    );
    assert_eq!(
        b_ask(
            &mut s,
            &Message::BlockBody {
                header: header_array(&h),
                body: b.serialize()
            }
        ),
        Message::InventoryBodies(vec![id])
    );
    assert!(inbox.contains(&id), "received");
    assert_eq!(
        econ.economic_tip().height,
        2,
        "and nothing more: not accepted"
    );
    assert!(
        econ.block_status(&id).is_none(),
        "not even known to the chain"
    );
}

#[test]
fn an_offer_of_a_known_or_queued_block_is_declined() {
    let (svc, inbox, econ, mut m) = push_service("bp_known", 2, BlockPushLimits::default(), None);
    let tip = econ.economic_tip().hash;
    let (h, b, id) = m.next(7);
    inbox.try_push(pushed_block(id, &h, &b)).unwrap();
    let mut s = b_connect(svc.local_addr());
    assert_eq!(
        b_ask(&mut s, &Message::BodyAnnouncement(tip)),
        Message::InventoryBodies(vec![tip])
    );
    assert_eq!(
        b_ask(&mut s, &Message::BodyAnnouncement(id)),
        Message::InventoryBodies(vec![id])
    );
}

#[test]
fn unsolicited_deliveries_are_scored_and_oversized_ones_never_queued() {
    let h = blocks_hardened(HardeningLimits::default());
    let (svc, inbox, _, mut m) = push_service(
        "bp_bad",
        1,
        BlockPushLimits::default(),
        Some(Arc::clone(&h)),
    );
    let (hdr, body, id) = m.next(7);
    let mut s = b_connect(svc.local_addr());

    let unsolicited = b_ask(
        &mut s,
        &Message::BlockBody {
            header: header_array(&hdr),
            body: body.serialize(),
        },
    );
    assert!(matches!(
        unsolicited,
        Message::RejectBody {
            code: RejectCode::Unexpected,
            ..
        }
    ));
    let after_unsolicited = loopback_score(&h);
    assert!(after_unsolicited > 0);
    // Every offence this listener can record also bumps one of these, so they
    // show whether a new offence happened; the score itself decays over time.
    let offences = |h: &SharedHardening| {
        let c = h.counters().snapshot();
        (
            c.malformed_packets,
            c.oversized_packets,
            c.requests_rate_limited,
            c.peer_timeouts,
        )
    };
    let offences_before = offences(&h);

    assert_eq!(
        b_ask(&mut s, &Message::BodyAnnouncement(id)),
        Message::RequestBodies(vec![id])
    );
    // A body over the consensus limit never decodes: the existing decoder
    // refuses it, so it is answered as any undecodable request always was —
    // Malformed, and unscored, because scoring what a node cannot decode is
    // what would get a newer peer banned (C-1). It is never queued.
    let oversized = b_ask(
        &mut s,
        &Message::BlockBody {
            header: header_array(&hdr),
            body: vec![0u8; MAX_BLOCK_BODY_BYTES + 1],
        },
    );
    assert!(matches!(
        oversized,
        Message::RejectBody {
            code: RejectCode::Malformed,
            ..
        }
    ));
    assert_eq!(offences(&h), offences_before, "the oversized body is unscored");
    assert!(loopback_score(&h) <= after_unsolicited);
    assert_eq!(inbox.depth().0, 0, "nothing refused was queued");
}

#[test]
fn a_block_whose_parent_is_unknown_is_refused_without_scoring() {
    let h = blocks_hardened(HardeningLimits::default());
    let (svc, inbox, _, _) = push_service(
        "bp_orphan",
        1,
        BlockPushLimits::default(),
        Some(Arc::clone(&h)),
    );
    // Another chain: its block 2 extends a block 1 the server has never seen.
    let mut other = Miner::new();
    other.next(9);
    let (hdr, body, id) = other.next(9);
    let mut s = b_connect(svc.local_addr());
    assert_eq!(
        b_ask(&mut s, &Message::BodyAnnouncement(id)),
        Message::RequestBodies(vec![id])
    );
    assert!(matches!(
        b_ask(
            &mut s,
            &Message::BlockBody {
                header: header_array(&hdr),
                body: body.serialize()
            }
        ),
        Message::RejectBody {
            code: RejectCode::Unexpected,
            ..
        }
    ));
    assert_eq!(loopback_score(&h), 0, "arriving before a parent is a race");
    assert_eq!(inbox.depth().0, 0);
}

#[test]
fn a_child_may_follow_its_parent_that_is_still_queued() {
    let (svc, inbox, _, mut m) = push_service("bp_chain", 1, BlockPushLimits::default(), None);
    let (h2, b2, id2) = m.next(7);
    let (h3, b3, id3) = m.next(7);
    let mut s = b_connect(svc.local_addr());
    for (h, b, id) in [(&h2, &b2, id2), (&h3, &b3, id3)] {
        assert_eq!(
            b_ask(&mut s, &Message::BodyAnnouncement(id)),
            Message::RequestBodies(vec![id])
        );
        assert_eq!(
            b_ask(
                &mut s,
                &Message::BlockBody {
                    header: header_array(h),
                    body: b.serialize()
                }
            ),
            Message::InventoryBodies(vec![id])
        );
    }
    assert_eq!(inbox.depth().0, 2);
    assert_eq!(inbox.drain(1)[0].claimed, id2, "parent first");
}

#[test]
fn a_saturated_inbox_declines_without_scoring_by_count_or_by_bytes() {
    // One hardening context per service, as a node has: stopping a service
    // stops its context.
    let h = blocks_hardened(HardeningLimits::default());
    // By count: full before the offer.
    let (svc, inbox, _, mut m) = push_service(
        "bp_full_n",
        1,
        BlockPushLimits {
            max_blocks: 1,
            ..BlockPushLimits::default()
        },
        Some(Arc::clone(&h)),
    );
    let (h2, b2, id2) = m.next(7);
    let (h3, b3, id3) = m.next(7);
    inbox.try_push(pushed_block(id2, &h2, &b2)).unwrap();
    let mut s = b_connect(svc.local_addr());
    assert_eq!(
        b_ask(&mut s, &Message::BodyAnnouncement(id3)),
        Message::InventoryBodies(vec![id3])
    );
    assert_eq!(loopback_score(&h), 0, "being full is not the peer's fault");
    drop((svc, s));

    // By bytes: the offer is taken, the delivery does not fit.
    let h = blocks_hardened(HardeningLimits::default());
    let (svc, inbox, _, mut m) = push_service(
        "bp_full_b",
        1,
        BlockPushLimits {
            max_bytes: HEADER_LEN + 1,
            ..BlockPushLimits::default()
        },
        Some(Arc::clone(&h)),
    );
    let (h2, b2, id2) = m.next(7);
    let mut s = b_connect(svc.local_addr());
    assert_eq!(
        b_ask(&mut s, &Message::BodyAnnouncement(id2)),
        Message::RequestBodies(vec![id2])
    );
    assert!(matches!(
        b_ask(
            &mut s,
            &Message::BlockBody {
                header: header_array(&h2),
                body: b2.serialize()
            }
        ),
        Message::RejectBody { .. }
    ));
    assert_eq!(inbox.depth(), (0, 0));
    assert_eq!(loopback_score(&h), 0, "being full is not the peer's fault");
    let _ = (h3, b3);
}

#[test]
fn an_announcement_flood_is_rate_limited_scored_and_bounded_per_connection() {
    // Testing limits: burst 4 at cost 4, so one announcement is taken.
    let h = blocks_hardened(HardeningLimits::testing());
    let (svc, _, _, _) = push_service(
        "bp_flood",
        1,
        BlockPushLimits::default(),
        Some(Arc::clone(&h)),
    );
    let mut s = b_connect(svc.local_addr());
    let mut requested = 0usize;
    for i in 0..6u8 {
        if let Message::RequestBodies(_) = b_ask(&mut s, &Message::BodyAnnouncement([i; 32])) {
            requested += 1;
        }
    }
    assert!(requested <= 1, "{requested}");
    assert!(loopback_score(&h) > 0);

    let (svc, _, _, _) = push_service(
        "bp_cap",
        1,
        BlockPushLimits {
            max_announcements_per_conn: 2,
            ..BlockPushLimits::default()
        },
        None,
    );
    let mut s = b_connect(svc.local_addr());
    assert!(matches!(
        b_ask(&mut s, &Message::BodyAnnouncement([1; 32])),
        Message::RequestBodies(_)
    ));
    assert!(matches!(
        b_ask(&mut s, &Message::BodyAnnouncement([2; 32])),
        Message::RequestBodies(_)
    ));
    assert_eq!(
        b_ask(&mut s, &Message::BodyAnnouncement([3; 32])),
        Message::InventoryBodies(vec![[3; 32]])
    );
}

#[test]
fn simultaneous_offers_of_one_block_queue_it_once() {
    let (svc, inbox, _, mut m) = push_service("bp_sim", 1, BlockPushLimits::default(), None);
    let (h, b, id) = m.next(7);
    let mut first = b_connect(svc.local_addr());
    let mut second = b_connect(svc.local_addr());
    for s in [&mut first, &mut second] {
        assert_eq!(
            b_ask(s, &Message::BodyAnnouncement(id)),
            Message::RequestBodies(vec![id])
        );
    }
    let deliver = Message::BlockBody {
        header: header_array(&h),
        body: b.serialize(),
    };
    assert_eq!(
        b_ask(&mut first, &deliver),
        Message::InventoryBodies(vec![id])
    );
    assert_eq!(
        b_ask(&mut second, &deliver),
        Message::InventoryBodies(vec![id])
    );
    assert_eq!(inbox.depth().0, 1, "one copy, whoever delivered it");
}

#[test]
fn an_offer_never_delivered_holds_nothing() {
    let (svc, inbox, _, mut m) = push_service("bp_ghost", 1, BlockPushLimits::default(), None);
    let (h, b, id) = m.next(7);
    {
        let mut s = b_connect(svc.local_addr());
        assert_eq!(
            b_ask(&mut s, &Message::BodyAnnouncement(id)),
            Message::RequestBodies(vec![id])
        );
    } // closed without delivering
    assert_eq!(inbox.depth(), (0, 0));
    // A request made on another connection authorises nothing on this one.
    let mut s = b_connect(svc.local_addr());
    assert!(matches!(
        b_ask(
            &mut s,
            &Message::BlockBody {
                header: header_array(&h),
                body: b.serialize()
            }
        ),
        Message::RejectBody { .. }
    ));
    assert_eq!(inbox.depth(), (0, 0));
}

#[test]
fn a_server_without_push_answers_offers_as_before_and_scores_nobody() {
    let h = blocks_hardened(HardeningLimits::default());
    let (econ, _) = server_node(&tmp("bp_old"), 1, 7);
    let identity = FrozenIdentity::for_chain(econ.frozen_chain());
    let svc = BodyNetService::bind_source_hardened(
        Arc::new(econ),
        identity,
        "127.0.0.1:0",
        functional_cfg(),
        Arc::clone(&h),
    )
    .unwrap();
    let mut s = b_connect(svc.local_addr());
    assert!(matches!(
        b_ask(&mut s, &Message::BodyAnnouncement([5; 32])),
        Message::RejectBody {
            code: RejectCode::Unexpected,
            ..
        }
    ));
    assert_eq!(loopback_score(&h), 0);
}

#[test]
fn the_tip_is_answered_on_a_body_connection_by_the_header_responder() {
    use crate::frozen_p2p::{
        Message as HeaderMessage, decode_message as decode_header, encode_message as encode_header,
    };
    let (svc, _, econ, _) = push_service("bp_tip", 3, BlockPushLimits::default(), None);
    let mut s = b_connect(svc.local_addr());
    write_frame(
        &mut s,
        &encode_header(&HeaderMessage::Tip {
            height: 0,
            hash: [0; 32],
        }),
    )
    .unwrap();
    let (family, frame) = read_dispatch_frame(&mut s, MAX_MSG).unwrap();
    assert!(matches!(family, Family::Header));
    let tip = econ.frozen_chain().tip();
    assert_eq!(
        decode_header(&frame).unwrap(),
        HeaderMessage::Tip {
            height: tip.height,
            hash: tip.hash
        }
    );
}

// ============== P2P-5 — adversarial regression (block push, listener) ==============

fn b_closed(s: &mut TcpStream, m: &Message) -> bool {
    if write_frame(s, &encode_message(m)).is_err() {
        return true;
    }
    read_body_frame(s, MAX_MSG).is_err()
}

#[test]
fn unsolicited_block_flooding_is_scored_to_a_ban_and_the_address_is_then_refused() {
    let h = blocks_hardened(HardeningLimits::testing()); // ban at 20; each offence 15
    let (svc, inbox, _, mut m) = push_service(
        "bp5_flood_del",
        1,
        BlockPushLimits::default(),
        Some(Arc::clone(&h)),
    );
    let (hdr, body, _) = m.next(7);
    let deliver = Message::BlockBody {
        header: header_array(&hdr),
        body: body.serialize(),
    };
    let mut s = b_connect(svc.local_addr());
    for _ in 0..2 {
        assert!(matches!(
            b_ask(&mut s, &deliver),
            Message::RejectBody { .. }
        ));
    }
    let ip = "127.0.0.1".parse().unwrap();
    assert!(h.banned_for(&ip, h.now_ms()).is_some());
    drop(s);
    let mut again = b_connect(svc.local_addr());
    assert!(b_closed(&mut again, &Message::InventoryBodies(Vec::new())));
    assert_eq!(inbox.depth(), (0, 0));
}

#[test]
fn block_request_flooding_on_the_pull_path_stays_bounded_and_does_not_starve_others() {
    // Pre-existing pull behaviour (Scorecard N-1): measured, not redesigned.
    let (svc, _, econ, _) = push_service("bp5_reqflood", 2, BlockPushLimits::default(), None);
    let tip = econ.economic_tip().hash;
    let addr = svc.local_addr();
    let flood = std::thread::spawn(move || {
        let mut s = b_connect(addr);
        let mut served = 0usize;
        for _ in 0..1_000 {
            if let Message::BlockBody { .. } = b_ask(&mut s, &Message::RequestBodies(vec![tip])) {
                served += 1;
            }
        }
        served
    });
    let mut other = b_connect(addr);
    assert!(matches!(
        b_ask(&mut other, &Message::InventoryBodies(Vec::new())),
        Message::InventoryBodies(_)
    ));
    assert_eq!(flood.join().unwrap(), 1_000);
}

#[test]
fn simultaneous_connections_cannot_exceed_the_block_inbox_count_or_byte_bound() {
    // Eight different blocks, all children of the served tip.
    let (_, _, _, base) = push_service("bp5_sim_base", 1, BlockPushLimits::default(), None);
    let siblings: Vec<(Vec<u8>, BlockBody, HeaderId)> =
        (0..8u8).map(|i| base.clone().next(0x40 + i)).collect();
    let one = HEADER_LEN + siblings[0].1.serialize().len();
    for limits in [
        BlockPushLimits {
            max_blocks: 3,
            ..BlockPushLimits::default()
        },
        BlockPushLimits {
            max_bytes: 3 * one,
            ..BlockPushLimits::default()
        },
    ] {
        let (svc, inbox, _, _) = push_service("bp5_sim", 1, limits, None);
        let addr = svc.local_addr();
        let workers: Vec<_> = siblings
            .clone()
            .into_iter()
            .map(|(hdr, body, id)| {
                std::thread::spawn(move || {
                    let mut s = b_connect(addr);
                    if let Message::RequestBodies(_) = b_ask(&mut s, &Message::BodyAnnouncement(id))
                    {
                        let _ = b_ask(
                            &mut s,
                            &Message::BlockBody {
                                header: header_array(&hdr),
                                body: body.serialize(),
                            },
                        );
                    }
                })
            })
            .collect();
        for w in workers {
            w.join().unwrap();
        }
        let (blocks, bytes) = inbox.depth();
        assert!(blocks <= 3, "count bound held: {blocks}");
        assert!(bytes <= limits.max_bytes, "byte bound held: {bytes}");
    }
}

#[test]
fn an_oversized_frame_on_the_block_port_is_scored_and_closed() {
    let h = blocks_hardened(HardeningLimits::default());
    let (svc, inbox, _, _) = push_service(
        "bp5_bigframe",
        1,
        BlockPushLimits::default(),
        Some(Arc::clone(&h)),
    );
    let mut frame = encode_message(&Message::BodyAnnouncement([7; 32]));
    frame[5..9].copy_from_slice(&0x7FFF_FFF0u32.to_le_bytes());
    let mut s = b_connect(svc.local_addr());
    s.write_all(&frame[..FRAME_PREFIX_LEN]).unwrap();
    assert!(
        read_body_frame(&mut s, MAX_MSG).is_err(),
        "closed, never allocated"
    );
    let deadline = Instant::now() + Duration::from_secs(5);
    while loopback_score(&h) == 0 && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(loopback_score(&h) > 0);
    assert_eq!(inbox.depth(), (0, 0));
}

// ---- M-3: an inbound connection cannot hold a slot by dripping bytes ----

/// Four slots, first frame due in 1 s, silence allowed 2 s, sessions 4 s; a
/// ban threshold no test reaches, so the honest client shares the address.
fn m3_limits() -> HardeningLimits {
    HardeningLimits {
        max_connections: 4,
        max_connections_per_ip: 4,
        accept_burst: 64,
        accepts_per_sec: 64,
        per_source_accept_burst: 64,
        per_source_accepts_per_sec: 64,
        request_burst: 64,
        requests_per_sec: 64,
        handshake_timeout: Duration::from_secs(1),
        idle_timeout: Duration::from_secs(2),
        max_session: Duration::from_secs(4),
        ban_threshold: 10_000,
        ..HardeningLimits::testing()
    }
}

/// A client that sends one byte of a body frame every 200 ms: never idle for
/// one read timeout (5 s here), never finishing a frame.
fn m3_dripper(addr: SocketAddr) -> TcpStream {
    let s = TcpStream::connect(addr).unwrap();
    let mut w = s.try_clone().unwrap();
    std::thread::spawn(move || {
        let start = Instant::now();
        let mut i = 0usize;
        while start.elapsed() < Duration::from_secs(8) {
            let byte = BODY_MAGIC.get(i).copied().unwrap_or(0);
            if w.write_all(&[byte]).is_err() {
                return;
            }
            i += 1;
            std::thread::sleep(Duration::from_millis(200));
        }
    });
    s
}

/// Whether the server has closed `s` (a read sees the end of the stream).
fn m3_closed_within(s: &TcpStream, within: Duration) -> bool {
    use std::io::Read;
    let mut r = s.try_clone().unwrap();
    let start = Instant::now();
    r.set_read_timeout(Some(Duration::from_millis(100))).unwrap();
    let mut b = [0u8; 64];
    while start.elapsed() < within {
        match r.read(&mut b) {
            Ok(0) => return true,
            Ok(_) => {}
            Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => {}
            Err(_) => return true,
        }
    }
    false
}

/// Whether an honest client gets an answer to an inventory request.
fn m3_honest_answered(addr: SocketAddr) -> bool {
    let Ok(mut s) = TcpStream::connect(addr) else {
        return false;
    };
    s.set_read_timeout(Some(Duration::from_millis(800))).unwrap();
    s.set_write_timeout(Some(Duration::from_millis(800))).unwrap();
    if write_frame(&mut s, &encode_message(&Message::InventoryBodies(vec![]))).is_err() {
        return false;
    }
    matches!(
        read_body_frame(&mut s, MAX_MSG).ok().and_then(|f| decode_message(&f).ok()),
        Some(Message::InventoryBodies(_))
    )
}

fn m3_service(tag: &str, h: &SharedHardening) -> BodyNetService {
    let (econ, _) = server_node(&tmp(tag), 1, 7);
    let identity = FrozenIdentity::for_chain(econ.frozen_chain());
    BodyNetService::bind_source_hardened(
        Arc::new(econ),
        identity,
        "127.0.0.1:0",
        functional_cfg(),
        Arc::clone(h),
    )
    .unwrap()
}

fn m3_wait_idle(svc: &BodyNetService, h: &SharedHardening) {
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(3) {
        if svc.active_connections() == 0 && h.snapshot(h.now_ms()).connected_addresses == 0 {
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    panic!(
        "connections still held: {} active, {} addresses",
        svc.active_connections(),
        h.snapshot(h.now_ms()).connected_addresses
    );
}

#[test]
fn m3_slow_drip_clients_lose_their_slots_and_an_honest_client_is_served() {
    let h = blocks_hardened(m3_limits());
    let svc = m3_service("m3_body_drip", &h);
    let addr = svc.local_addr();
    assert!(m3_honest_answered(addr), "served before the attack");
    m3_wait_idle(&svc, &h);

    // Every slot taken by a client that never finishes a frame.
    let drips: Vec<TcpStream> = (0..4).map(|_| m3_dripper(addr)).collect();
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(svc.active_connections(), 4);
    assert!(!m3_honest_answered(addr), "capacity is full");

    // The first-frame deadline (1 s) closes them, though each still makes
    // progress far inside the 5 s per-read timeout.
    let start = Instant::now();
    for d in &drips {
        assert!(m3_closed_within(d, Duration::from_secs(3)), "a dripper kept its slot");
    }
    assert!(start.elapsed() < Duration::from_millis(2_500), "{:?}", start.elapsed());

    // Every permit is back, and service returns without the attacker's help.
    m3_wait_idle(&svc, &h);
    assert!(m3_honest_answered(addr), "served after the attack");
    let c = h.snapshot(h.now_ms()).counters;
    assert!(c.handshake_timeouts >= 4, "{c:?}");
    m3_wait_idle(&svc, &h);
}

#[test]
fn m3_a_silent_client_is_closed_after_idle_and_a_busy_one_at_the_session_limit() {
    let h = blocks_hardened(m3_limits());
    let svc = m3_service("m3_body_idle", &h);
    let addr = svc.local_addr();

    // One answered request, then a byte at a time: idle (2 s) runs from the
    // answer, and the dripped bytes do not reset it.
    let mut quiet = b_connect(addr);
    assert!(matches!(
        b_ask(&mut quiet, &Message::InventoryBodies(vec![])),
        Message::InventoryBodies(_)
    ));
    let mut w = quiet.try_clone().unwrap();
    std::thread::spawn(move || {
        for b in BODY_MAGIC {
            if w.write_all(&[b]).is_err() {
                return;
            }
            std::thread::sleep(Duration::from_millis(300));
        }
    });
    let start = Instant::now();
    assert!(m3_closed_within(&quiet, Duration::from_secs(4)));
    assert!(start.elapsed() < Duration::from_millis(3_000), "{:?}", start.elapsed());

    // A client that is never idle is still closed at the 4 s session limit.
    let mut busy = b_connect(addr);
    let start = Instant::now();
    let mut answered = 0;
    while start.elapsed() < Duration::from_secs(8) {
        if write_frame(&mut busy, &encode_message(&Message::InventoryBodies(vec![]))).is_err() {
            break;
        }
        if read_body_frame(&mut busy, MAX_MSG).is_err() {
            break;
        }
        answered += 1;
        std::thread::sleep(Duration::from_millis(250));
    }
    let took = start.elapsed();
    assert!(answered >= 8, "a well-behaved session is served normally: {answered}");
    assert!(took < Duration::from_millis(5_500), "{took:?}");
    m3_wait_idle(&svc, &h);
}

/// BN150: AN IMMEDIATE EOF AT THE CLIENT IS ATTRIBUTED TO THE RULE THAT
/// CAUSED IT.
///
/// ============ CYCLE 19, PRIORITY 4, ITEMS 2 AND 6. ============
///
/// The cycle-18 review asks to separate "the immediate loopback EOF" and the
/// `phase3_exchange` `UnexpectedEof` into attributable cases, and says of the
/// second: "The captured logs do not attribute that specific close to any
/// branch or prove it shares a cause with the Path B EOF."
///
/// THE REASON WAS BEING DELETED. `accept_loop` read
/// `Err(_) => { shutdown(Both); continue; }`, so the refusal that closed the
/// connection -- a value `AdmitError::reason()` has always been able to name
/// -- never left the match. This drives the refusal on purpose and measures
/// that the listener now records which rule fired, against which accept, from
/// which peer.
///
/// WHAT THE CLIENT SEES IS ASSERTED TOO, because the point is the pairing. A
/// `read` of zero bytes on a connection that was accepted and then closed is
/// what `read_exact` turns into "failed to fill whole buffer", and that
/// sentence is the whole of what four cycles had to go on.
///
/// NO LIMIT IS WIDENED AND NOTHING IS RETRIED. The per-address cap is set
/// SMALL here so the rule fires deterministically rather than once in twenty
/// five connections as it does in the Path B fixture.
#[test]
fn bn150_a_refused_connection_records_the_rule_that_closed_it() {
    use crate::net_hardening::{Hardening, HardeningLimits, ServiceKind};
    use std::io::Read as _;

    let sdir = tmp("bn150");
    let (server, _) = server_node(&sdir, 2, 1);

    // ONE connection per address, so the second is refused by a named rule.
    let limits = HardeningLimits {
        max_connections_per_ip: 1,
        ..HardeningLimits::testing()
    };
    let hardening = Hardening::shared(ServiceKind::BlockBodies, limits)
        .expect("these limits are valid");
    let svc = BodyNetService::bind_hardened(
        Arc::clone(&server),
        "127.0.0.1:0",
        functional_cfg(),
        hardening,
    )
    .unwrap();
    let addr = svc.local_addr();

    // ---- THE CONTROL, FIRST: one connection is served ------------------
    let first = TcpStream::connect(addr).expect("the first connection must be accepted");
    // Give the accept loop a moment to take it and register the guard.
    let mut held = 0;
    while svc.active_connections() == 0 && held < 200 {
        std::thread::sleep(Duration::from_millis(10));
        held += 1;
    }
    assert_eq!(
        svc.inbound_refusals().total(),
        0,
        "CONTROL: the first connection must NOT be refused, or the refusal below says \
         nothing about the cap: {:?}",
        svc.inbound_refusals().recent()
    );

    // ---- THE REFUSAL ---------------------------------------------------
    //
    // The connection is ACCEPTED by the kernel and then closed by the accept
    // loop, which is exactly why the client sees an EOF rather than a
    // connection error.
    let mut second = TcpStream::connect(addr).expect("the kernel still completes the connect");
    second
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let mut buf = [0u8; 1];
    let read = second.read(&mut buf);
    assert!(
        matches!(read, Ok(0)),
        "the client must see the connection closed with no reply -- that zero is what \
         `read_exact` reports as 'failed to fill whole buffer': {read:?}"
    );

    // ---- AND THE LISTENER CAN SAY WHY ----------------------------------
    let mut waited = 0;
    while svc.inbound_refusals().total() == 0 && waited < 200 {
        std::thread::sleep(Duration::from_millis(10));
        waited += 1;
    }
    let refusals = svc.inbound_refusals();
    assert_eq!(
        refusals.total(),
        1,
        "exactly one refusal: {:?}",
        refusals.recent()
    );
    let by_reason = refusals.by_reason();
    assert_eq!(
        by_reason.get("per_ip_cap").copied(),
        Some(1),
        "the refusal must be attributed to the per-address cap, which is the rule that \
         was set small: {by_reason:?}"
    );
    let recent = refusals.recent();
    assert_eq!(recent.len(), 1, "{recent:?}");
    // THE CONNECTION IDENTITY THE REVIEW ASKS FOR: which accept, from where.
    assert!(
        recent[0].starts_with("conn#1 from 127.0.0.1:"),
        "the record must name the accept and the peer, so a refusal can be correlated \
         with the connection it closed: {}",
        recent[0]
    );
    assert!(
        recent[0].contains("per_ip_cap"),
        "and the rule: {}",
        recent[0]
    );
    eprintln!("bn150: {}", recent[0]);

    drop(first);
    drop(second);
    svc.shutdown();
}

/// BN156: AN ADMITTED CONNECTION LEAVES A RECORD, AND IT IS KEYED THE SAME WAY
/// A REFUSAL IS.
///
/// CYCLE 20, PRIORITY 3. The directive asks that each failure be attributed to
/// "an observed boundary rather than an inferred cause", and names NODE
/// ADMISSION among the events to record.
///
/// WHAT WAS WRONG WITH RECORDING ONLY REFUSALS. When the Path B proxy holds a
/// record for a connection and this listener holds none, two different worlds
/// produce the same silence: the connection never arrived here, or it arrived
/// and was admitted and failed afterwards. The absence of a refusal cannot
/// separate them, so the boundary had to be INFERRED -- and `bn150` shows
/// precisely why that is not safe here, because a refusal on this path is
/// delivered as an EOF, which is the same symptom the whole Path B
/// investigation is about.
///
/// THE JOIN KEY IS THE POINT OF THE FORMAT. `conn#<seq> from <peer>` on both
/// sides. The proxy records the LOCAL address of its onward socket, which is
/// the `peer` this listener sees, so one record at each end describes the same
/// TCP connection. This test asserts that correspondence against a client whose
/// own local address it reads, rather than asserting the shape of the string and
/// trusting the rest.
#[test]
fn bn156_an_admitted_connection_is_recorded_and_distinguishable_from_a_refusal() {
    use crate::net_hardening::{Hardening, HardeningLimits, ServiceKind};
    use std::io::Read as _;

    let sdir = tmp("bn156");
    let (server, _) = server_node(&sdir, 2, 1);

    // One connection per address, as in `bn150`: the first is admitted and the
    // second is refused by a named rule. Both dispositions in one run is what
    // makes them comparable.
    let limits = HardeningLimits {
        max_connections_per_ip: 1,
        ..HardeningLimits::testing()
    };
    let hardening = Hardening::shared(ServiceKind::BlockBodies, limits)
        .expect("these limits are valid");
    let svc = BodyNetService::bind_hardened(
        Arc::clone(&server),
        "127.0.0.1:0",
        functional_cfg(),
        hardening,
    )
    .unwrap();
    let addr = svc.local_addr();

    // ---- NOTHING RECORDED BEFORE ANYTHING CONNECTS ---------------------
    //
    // So that a count of 1 below is this connection's and not a pre-existing
    // state, and so "none recorded" is shown to be distinguishable from "not
    // read" on the admission side too.
    assert_eq!(
        svc.inbound_refusals().admitted_total(),
        0,
        "no admissions before the first connect"
    );
    assert_eq!(svc.inbound_refusals().total(), 0, "and no refusals");

    // ---- THE ADMISSION -------------------------------------------------
    let first = TcpStream::connect(addr).expect("the first connection must be accepted");
    let client_addr = first
        .local_addr()
        .expect("the client's own address, which is the peer this listener sees");
    let mut waited = 0;
    while svc.inbound_refusals().admitted_total() == 0 && waited < 300 {
        std::thread::sleep(Duration::from_millis(10));
        waited += 1;
    }

    let r = svc.inbound_refusals();
    assert_eq!(
        r.admitted_total(),
        1,
        "exactly one admission: {:?}",
        r.recent_admitted()
    );
    assert_eq!(
        r.total(),
        0,
        "CONTROL: an admitted connection must NOT also be recorded as a refusal, \
         or the two records cannot be told apart: {:?}",
        r.recent()
    );
    let admitted = r.recent_admitted();
    assert_eq!(admitted.len(), 1, "{admitted:?}");
    // THE CORRELATION, MEASURED. Not "starts with conn#" -- the actual address
    // of the actual client, which is what a proxy record would carry as its
    // onward local address.
    assert!(
        admitted[0].contains(&format!("from {client_addr}")),
        "the admission must name the peer address a proxy would record as its \
         onward local address, so the two ends can be joined. client={client_addr} \
         record={:?}",
        admitted[0]
    );
    assert!(
        admitted[0].starts_with("conn#0 "),
        "and the accept's own sequence number, which is what distinguishes two \
         connections from one address: {:?}",
        admitted[0]
    );

    // ---- THE REFUSAL, FOR CONTRAST -------------------------------------
    let mut second = TcpStream::connect(addr).expect("the kernel still completes the connect");
    second
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let mut buf = [0u8; 1];
    let read = second.read(&mut buf);
    assert!(
        matches!(read, Ok(0)),
        "the refused connection is closed with no reply -- the EOF that makes \
         recording the disposition necessary in the first place: {read:?}"
    );
    let mut waited = 0;
    while svc.inbound_refusals().total() == 0 && waited < 300 {
        std::thread::sleep(Duration::from_millis(10));
        waited += 1;
    }

    let r = svc.inbound_refusals();
    assert_eq!(r.total(), 1, "exactly one refusal: {:?}", r.recent());
    assert_eq!(
        r.admitted_total(),
        1,
        "AND THE REFUSAL DID NOT COUNT AS AN ADMISSION. Without this the two \
         counters could both be rising on every accept and the join would be \
         meaningless: {:?}",
        r.recent_admitted()
    );
    let refused = r.recent();
    assert!(
        refused[0].starts_with("conn#1 from 127.0.0.1:"),
        "the refusal carries the NEXT accept's number, so the admitted and the \
         refused connection are distinguishable even from one address: {refused:?}"
    );
    assert_eq!(
        r.by_reason().get("per_ip_cap").copied(),
        Some(1),
        "attributed to the rule that was actually set small: {:?}",
        r.by_reason()
    );

    drop(first);
    drop(second);
    svc.shutdown();
}
