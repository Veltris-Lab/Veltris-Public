// Tests for the deterministic mining-pool protocol (Phase 118).

use super::accounting::{Accounting, share_ppm, share_work};
use super::client::{JobView, MinerContext, PoolClient};
use super::errors::{CorruptReason, NameError, PoolError, REJECT_REASON_COUNT, RejectReason};
use super::jobs::{Job, NoncePartition};
use super::protocol::{
    self, Credential, FrameReader, Message, POOL_MAGIC, POOL_PROTOCOL_VERSION, ReadStep, WireError,
    decode, encode, frame_total_len, target_bytes,
};
use super::server::{PoolServer, handle_message};
use super::session::{PoolAuth, canonical_worker_name, worker_token};
use super::shares::ShareOutcome;
use super::store::{self, StoreIdentity};
use super::{Pool, PoolConfig, PoolLimits, PoolNode, effective_share_target, share};

use crate::block_body::{BlockBody, Transaction, TxOutput};
use crate::block_template::{BlockTemplateBuilder, TemplateConfig};
use crate::econ_address::{Address, AddressNetwork};
use crate::econ_block::block_subsidy;
use crate::econ_chain::{ConnectOutcome, EconomicChain, EconomicChainConfig};
use crate::econ_mempool::{Mempool, MempoolConfig};
use crate::econ_wallet::{SpendRequest, Wallet};
use crate::frozen_chain::GenesisSpec;
use crate::header::CanonicalHeader;
use crate::u256::U256;
use crate::utxo::{OutPoint, Utxo, UtxoSet};
use crate::veltrishash::VeltrisHashParams;

use std::path::PathBuf;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

const MAGIC: u32 = 0x5445_5354; // "TEST"
const POW_LIMIT: U256 = U256::pow2(255);
const NET: AddressNetwork = AddressNetwork::Testnet;
const COIN: u64 = 1_000_000;
const KEY: u8 = 21;
const POOL_KEY: u8 = 44;
const TOKEN_KEY: [u8; 32] = [7u8; 32];
const HASHES: u64 = 200_000;
const TAG: [u8; 24] = *b"veltris-pool/1\0\0\0\0\0\0\0\0\0\0";

/// Genesis time: an hour before now, so the chain is "on schedule" and the ASERT
/// target sits below the proof-of-work limit — which is what makes an *easier*
/// share target possible at all.
fn t0() -> u64 {
    static T: OnceLock<u64> = OnceLock::new();
    *T.get_or_init(|| super::unix_now().saturating_sub(3600))
}

// --------------------------------------------------------------------------
// fixtures
// --------------------------------------------------------------------------

fn cheap() -> VeltrisHashParams {
    VeltrisHashParams::new(64 * 1024, 256)
}

fn grind_genesis() -> CanonicalHeader {
    use crate::block_validation::header_pow_hash;
    use crate::compact_target::{decode_compact_target, encode_compact_target};
    use crate::pow_compare::hash_meets_target;
    let nbits = encode_compact_target(U256::pow2(254)).unwrap();
    let target = decode_compact_target(nbits, POW_LIMIT).unwrap();
    let mut nonce = 0u64;
    loop {
        let h = CanonicalHeader {
            height: 0,
            prev_hash: [0u8; 32],
            merkle_root: [0u8; 32],
            timestamp: t0(),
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
    static S: OnceLock<GenesisSpec> = OnceLock::new();
    S.get_or_init(|| GenesisSpec::from_header(grind_genesis(), MAGIC, POW_LIMIT, cheap()).unwrap())
        .clone()
}

/// A directory no other run can collide with (pids are recycled on Windows and
/// these outlive the run — the Phase-115 lesson).
fn tmpdir(tag: &str) -> PathBuf {
    static N: AtomicU64 = AtomicU64::new(0);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let dir = std::env::temp_dir().join(format!(
        "vltr_pool_{tag}_{}_{}_{}",
        std::process::id(),
        nanos,
        N.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::create_dir_all(&dir);
    dir
}

fn pkh_of(seed: u8) -> [u8; 32] {
    let pk = ed25519_dalek::SigningKey::from_bytes(&[seed; 32])
        .verifying_key()
        .to_bytes();
    crate::authorization::pubkey_hash(&pk)
}

fn addr_of(seed: u8) -> Address {
    Address::p2pkh(NET, pkh_of(seed))
}

fn seed_utxos(seed: u8, n: u8) -> UtxoSet {
    let mut set = UtxoSet::new();
    for i in 0..n {
        set.insert(
            OutPoint::new([0xA0 + i; 32], 0),
            Utxo {
                amount: COIN,
                output_type: 0,
                pkh: pkh_of(seed),
                height_created: 0,
                is_coinbase: false,
            },
        );
    }
    set
}

fn chain_config(coins: u8) -> EconomicChainConfig {
    EconomicChainConfig {
        spec: spec(),
        network_name: "test".into(),
        chain_id: MAGIC,
        pow_limit: POW_LIMIT,
        genesis_utxos: seed_utxos(KEY, coins),
    }
}

fn pool_config() -> PoolConfig {
    PoolConfig {
        network: NET,
        chain_id: MAGIC,
        payout_address: addr_of(POOL_KEY).encode(),
        coinbase_tag: TAG,
        // Easier than the network target (which sits near 2^254), so a share is
        // not automatically a block.
        share_target: U256::pow2(255),
        max_share_target: U256::pow2(255),
        partitions: 4,
        auth: PoolAuth::with_token_key(TOKEN_KEY),
        limits: PoolLimits::testing(),
    }
}

fn direct_builder() -> BlockTemplateBuilder {
    BlockTemplateBuilder::new(TemplateConfig {
        payout_pkh: addr_of(POOL_KEY).pkh(),
        payout_output_type: addr_of(POOL_KEY).output_type(),
        coinbase_tag: TAG,
        ..TemplateConfig::default()
    })
}

fn ctx() -> MinerContext {
    MinerContext {
        network_magic: MAGIC,
        pow_params: cheap(),
    }
}

/// A pool over a fresh chain, plus a wallet that can fund the mempool.
struct Fixture {
    pool: Pool,
    wallet: Wallet,
    coins: u8,
    dir: PathBuf,
}

fn fixture_with(tag: &str, coins: u8, config: PoolConfig) -> Fixture {
    let dir = tmpdir(tag);
    let chain = EconomicChain::open(chain_config(coins), &dir).unwrap();
    let mut mempool = Mempool::new(MempoolConfig::default(), MAGIC);
    mempool.update_chain(
        chain.utxo_set().clone(),
        chain.economic_tip().height,
        &[],
        &[],
    );
    let mut wallet = Wallet::new(NET, MAGIC);
    wallet.import_private_key([KEY; 32], "primary").unwrap();
    wallet.sync_from_chain_state(&chain);
    wallet.sync_mempool(&mempool);
    let pool = Pool::new(config, PoolNode { chain, mempool }, t0()).unwrap();
    Fixture {
        pool,
        wallet,
        coins,
        dir,
    }
}

fn fixture(tag: &str, coins: u8) -> Fixture {
    fixture_with(tag, coins, pool_config())
}

fn token(worker: &str) -> [u8; 32] {
    worker_token(&TOKEN_KEY, worker)
}

/// Whether two ledgers hold the same **durable** content.
///
/// Per-job totals are deliberately excluded: they are keyed by job id, and job
/// ids are explicitly not persisted (that is what stops a pre-restart share from
/// being credited twice), so a restored ledger never has them.
fn same_ledger(a: &Accounting, b: &Accounting) -> bool {
    a.totals() == b.totals()
        && a.started_at() == b.started_at()
        && a.blocks() == b.blocks()
        && a.workers() == b.workers()
}

impl Fixture {
    /// Open a session and take it all the way through the handshake.
    fn connect(&mut self, worker: &str, now: u64) -> u64 {
        let id = self.pool.open_session("127.0.0.1", now).unwrap();
        self.pool.hello(id, "test-miner/1", now).unwrap();
        let cred = Credential::new(&token(worker)).unwrap();
        self.pool.authorize(id, worker, &cred, now).unwrap();
        self.pool.subscribe(id, now).unwrap();
        id
    }

    fn job(&mut self, session: u64, now: u64) -> Job {
        self.pool.next_job(session, now).unwrap()
    }

    fn view(&self, job: &Job) -> JobView {
        JobView::from_message(&self.pool.job_message(job)).unwrap()
    }

    fn genesis_utxos(&self) -> UtxoSet {
        seed_utxos(KEY, self.coins)
    }

    /// Queue a payment so the next template carries a real transaction.
    fn pay(&mut self, to: u8, amount: u64) -> [u8; 32] {
        self.wallet.sync_from_chain_state(&self.pool.node().chain);
        self.wallet.sync_mempool(&self.pool.node().mempool);
        let (_, tx) = self
            .wallet
            .create_transaction(&SpendRequest::pay(&addr_of(to), amount))
            .unwrap();
        let txid = tx.txid();
        self.wallet
            .submit(&mut self.pool.node_mut().mempool, &tx)
            .unwrap();
        txid
    }

    /// Find and submit a share that is **not** a block.
    fn submit_share_only(&mut self, session: u64, now: u64) -> (Job, u64, ShareOutcome) {
        let job = self.job(session, now);
        let view = self.view(&job);
        let nonce = view
            .solve_share_only(&ctx(), HASHES)
            .expect("a share-only nonce exists");
        let out = self
            .pool
            .submit_share(session, job.id, job.partition.index, nonce, now)
            .unwrap();
        (job, nonce, out)
    }

    /// Find and submit a nonce that meets the network target.
    fn submit_block(&mut self, session: u64, now: u64) -> (Job, u64, ShareOutcome) {
        let job = self.job(session, now);
        let view = self.view(&job);
        let nonce = view
            .solve(&ctx(), view.network_target, HASHES)
            .expect("a network-target nonce exists");
        let out = self
            .pool
            .submit_share(session, job.id, job.partition.index, nonce, now)
            .unwrap();
        (job, nonce, out)
    }
}

/// `count` nonces in this job's partition whose digest misses `target`.
fn losing_nonces(view: &JobView, target: U256, count: usize) -> Vec<u64> {
    let mut out = Vec::with_capacity(count);
    let mut n = view.nonce_start;
    while out.len() < count && n < view.nonce_start.saturating_add(HASHES) {
        if !crate::pow_compare::hash_meets_target(&view.pow_hash(&ctx(), n), target) {
            out.push(n);
        }
        n += 1;
    }
    assert_eq!(out.len(), count, "not enough losing nonces were found");
    out
}

/// A side-branch header (used only to force a reorganization).
fn mine_side(
    s: &GenesisSpec,
    parent: &CanonicalHeader,
    parent_hash: [u8; 32],
    ancestors: &[u64],
    height: u64,
) -> (Vec<u8>, CanonicalHeader, [u8; 32], u64) {
    use crate::asert::asert_next_target;
    use crate::block_validation::header_pow_hash;
    use crate::compact_target::{decode_compact_target, encode_compact_target};
    use crate::pow_compare::hash_meets_target;
    use crate::types::median_time_past;

    let mtp = median_time_past(ancestors);
    let anchor = s.params().anchor();
    let t = asert_next_target(
        anchor.target,
        anchor.height,
        anchor.time,
        parent.height,
        mtp as i64,
        POW_LIMIT,
    );
    let nbits = encode_compact_target(t).unwrap();
    let target = decode_compact_target(nbits, POW_LIMIT).unwrap();
    let merkle = side_body(height).merkle_root();
    let timestamp = (t0() + 100 * height).max(mtp + 1);
    let mut nonce = 0u64;
    loop {
        let h = CanonicalHeader {
            height,
            prev_hash: parent_hash,
            merkle_root: merkle,
            timestamp,
            nbits,
            nonce,
        };
        let ser = h.serialize();
        let d = header_pow_hash(MAGIC, &ser, s.pow_params());
        if hash_meets_target(&d, target) {
            return (ser.to_vec(), h, d, timestamp);
        }
        nonce += 1;
    }
}

fn side_body(height: u64) -> BlockBody {
    let mut tag = [0u8; 24];
    tag[0] = 0xB0;
    tag[1] = height as u8;
    BlockBody {
        transactions: vec![Transaction::new_coinbase(
            height,
            tag,
            vec![TxOutput {
                amount: block_subsidy(height),
                output_type: 0,
                pkh: pkh_of(9),
            }],
        )],
    }
}

/// Every message, for the round-trip and canonicality properties.
fn every_message() -> Vec<Message> {
    vec![
        Message::Hello {
            agent: "veltris-miner/1".into(),
            capabilities: protocol::SERVER_CAPABILITIES,
        },
        Message::AuthorizeWorker {
            worker: "rig-1".into(),
            credential: Credential::new(&[9u8; 32]).unwrap(),
        },
        Message::Subscribe,
        Message::SubmitShare {
            job_id: 7,
            partition: 3,
            nonce: 0xDEAD_BEEF_1234_5678,
        },
        Message::Ping { token: 42 },
        Message::Disconnect {
            reason: "done".into(),
        },
        Message::HelloAck {
            server_version: POOL_PROTOCOL_VERSION,
            capabilities: protocol::SERVER_CAPABILITIES,
            network: NET.to_byte(),
            chain_id: MAGIC,
            session_id: 5,
        },
        Message::AuthorizationResult {
            authorized: true,
            code: 0,
            message: "authorized".into(),
        },
        Message::SubscriptionResult {
            partition: 1,
            partitions: 4,
            nonce_start: 1 << 62,
            nonce_end: (1u64 << 63) - 1,
            share_target: target_bytes(U256::pow2(250)),
        },
        Message::NewMiningJob {
            job_id: 11,
            generation: 3,
            height: 9,
            prev_hash: [1u8; 32],
            parent_height: 8,
            merkle_root: [2u8; 32],
            timestamp: 1_700_000_600,
            nbits: 0x1D00_FFFF,
            network_target: target_bytes(U256::pow2(240)),
            share_target: target_bytes(U256::pow2(250)),
            nonce_start: 0,
            nonce_end: u64::MAX,
            created_at: 1_700_000_601,
            clean_jobs: true,
        },
        Message::SetShareTarget {
            share_target: target_bytes(U256::pow2(251)),
        },
        Message::ShareAccepted {
            job_id: 11,
            nonce: 99,
            accepted: 4,
            work: target_bytes(U256::from_u64(1234)),
        },
        Message::ShareRejected {
            job_id: 11,
            nonce: 99,
            code: RejectReason::Stale.code(),
            message: RejectReason::Stale.phrase().into(),
        },
        Message::BlockAccepted {
            job_id: 11,
            height: 9,
            hash: [3u8; 32],
        },
        Message::BlockRejected {
            job_id: 11,
            code: RejectReason::BlockRejected.code(),
            message: RejectReason::BlockRejected.phrase().into(),
        },
        Message::Pong { token: 42 },
        Message::ServerNotice {
            code: RejectReason::ShuttingDown.code(),
            message: RejectReason::ShuttingDown.phrase().into(),
        },
    ]
}

// ============================== protocol ==============================

#[test]
fn every_message_round_trips_and_encodes_canonically() {
    for msg in every_message() {
        let bytes = encode(&msg);
        assert_eq!(&bytes[0..4], &POOL_MAGIC);
        assert_eq!(frame_total_len(&bytes).unwrap(), bytes.len());
        let back = decode(&bytes).expect("decodes");
        assert_eq!(back, msg, "round trip for kind {}", msg.kind());
        // Canonical: re-encoding the decoded value reproduces the exact bytes.
        assert_eq!(encode(&back), bytes);
    }
    // The kind codes are the documented, stable ones.
    let kinds: Vec<u16> = every_message().iter().map(|m| m.kind()).collect();
    assert_eq!(
        kinds,
        vec![
            1, 2, 3, 4, 5, 6, 101, 102, 103, 104, 105, 106, 107, 108, 109, 110, 111
        ]
    );
}

#[test]
fn frame_length_is_bounded_before_any_allocation() {
    let good = encode(&Message::Ping { token: 1 });

    // A foreign magic never reaches the payload.
    let mut bad = good.clone();
    bad[0] = b'X';
    assert_eq!(frame_total_len(&bad), Err(WireError::BadMagic));
    assert_eq!(decode(&bad), Err(WireError::BadMagic));

    // An unsupported version is refused by version, not by content.
    let mut v = good.clone();
    v[4] = 9;
    assert_eq!(
        frame_total_len(&v),
        Err(WireError::BadVersion {
            got: 9,
            expected: POOL_PROTOCOL_VERSION
        })
    );

    // A hostile length is rejected without allocating it.
    let mut huge = good.clone();
    huge[8..12].copy_from_slice(&u32::MAX.to_le_bytes());
    assert!(matches!(
        frame_total_len(&huge),
        Err(WireError::Oversized { .. })
    ));

    // A short prefix, a truncated payload, and trailing bytes are all distinct.
    assert_eq!(frame_total_len(&good[..5]), Err(WireError::Truncated));
    assert_eq!(decode(&good[..good.len() - 1]), Err(WireError::Truncated));
    let mut extra = good.clone();
    extra.push(0);
    assert_eq!(decode(&extra), Err(WireError::TrailingBytes { count: 1 }));

    // An unknown kind is named, not guessed at.
    let mut unknown = good.clone();
    unknown[6..8].copy_from_slice(&999u16.to_le_bytes());
    assert_eq!(decode(&unknown), Err(WireError::UnknownKind { kind: 999 }));
}

#[test]
fn oversized_strings_and_credentials_are_refused() {
    // A declared string length beyond the bound is refused before the take.
    let mut frame = Vec::new();
    frame.extend_from_slice(&POOL_MAGIC);
    frame.extend_from_slice(&POOL_PROTOCOL_VERSION.to_le_bytes());
    frame.extend_from_slice(&protocol::KIND_DISCONNECT.to_le_bytes());
    frame.extend_from_slice(&2u32.to_le_bytes());
    frame.extend_from_slice(&(protocol::MAX_STRING_LEN as u16 + 1).to_le_bytes());
    assert!(matches!(decode(&frame), Err(WireError::TooLong { .. })));

    assert!(matches!(
        Credential::new(&vec![0u8; protocol::MAX_CREDENTIAL_BYTES + 1]),
        Err(WireError::TooLong { .. })
    ));
}

#[test]
fn credentials_are_redacted_and_compared_in_constant_time() {
    let secret = [0xABu8; 32];
    let c = Credential::new(&secret).unwrap();
    let text = format!("{c:?}");
    assert_eq!(text, "Credential(<redacted>)");

    assert!(c.ct_eq(&Credential::new(&secret).unwrap()));
    assert!(!c.ct_eq(&Credential::new(&[0xACu8; 32]).unwrap()));
    assert!(!c.ct_eq(&Credential::new(&secret[..31]).unwrap()));

    // A message carrying a credential never prints it either.
    let msg = Message::AuthorizeWorker {
        worker: "rig".into(),
        credential: c,
    };
    let printed = format!("{msg:?}");
    assert!(printed.contains("<redacted>"));
    assert!(!printed.contains("171"));
}

#[test]
fn the_frame_reader_reassembles_split_frames_and_bounds_its_buffer() {
    let a = encode(&Message::Ping { token: 1 });
    let b = encode(&Message::Pong { token: 2 });
    let mut stream: Vec<u8> = Vec::new();
    stream.extend_from_slice(&a);
    stream.extend_from_slice(&b);

    // One byte at a time: a partial frame is idle, never an error, and never lost.
    struct Trickle<'a> {
        bytes: &'a [u8],
        at: usize,
    }
    impl std::io::Read for Trickle<'_> {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            if self.at >= self.bytes.len() {
                return Ok(0);
            }
            buf[0] = self.bytes[self.at];
            self.at += 1;
            Ok(1)
        }
    }
    let mut r = FrameReader::new();
    let mut src = Trickle {
        bytes: &stream,
        at: 0,
    };
    let mut got = Vec::new();
    loop {
        match r.step(&mut src).unwrap() {
            ReadStep::Frame(f) => got.push(decode(&f).unwrap()),
            ReadStep::Idle => {}
            ReadStep::Eof => break,
        }
    }
    assert_eq!(
        got,
        vec![Message::Ping { token: 1 }, Message::Pong { token: 2 }]
    );

    // A client streaming an enormous declared frame cannot grow the reader:
    // the buffer is bounded by the frame cap however long it keeps sending.
    struct Flood;
    impl std::io::Read for Flood {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            buf[0..4].copy_from_slice(&POOL_MAGIC);
            buf[4..6].copy_from_slice(&POOL_PROTOCOL_VERSION.to_le_bytes());
            buf[6..8].copy_from_slice(&protocol::KIND_PING.to_le_bytes());
            buf[8..12].copy_from_slice(&(protocol::MAX_FRAME_BYTES as u32 - 12).to_le_bytes());
            Ok(buf.len())
        }
    }
    let mut r2 = FrameReader::new();
    let mut flood = Flood;
    for _ in 0..2000 {
        if let Err(e) = r2.step(&mut flood) {
            // The defensive guard, if it ever fires, is a bound, not a panic.
            assert!(matches!(e, WireError::Oversized { .. }));
            break;
        }
        assert!(
            r2.buffered() <= protocol::MAX_FRAME_BYTES,
            "the reader buffer must stay bounded"
        );
    }

    // A frame declaring more than the cap is refused outright, before a byte of
    // it is allocated.
    let mut over = [0u8; protocol::FRAME_PREFIX_LEN];
    over[0..4].copy_from_slice(&POOL_MAGIC);
    over[4..6].copy_from_slice(&POOL_PROTOCOL_VERSION.to_le_bytes());
    over[6..8].copy_from_slice(&protocol::KIND_PING.to_le_bytes());
    over[8..12].copy_from_slice(&(protocol::MAX_FRAME_BYTES as u32).to_le_bytes());
    let mut r3 = FrameReader::new();
    let mut src = &over[..];
    assert!(matches!(
        r3.step(&mut src),
        Err(WireError::Oversized { .. })
    ));
}

// ============================== partitions ==============================

#[test]
fn partitions_are_disjoint_and_cover_the_whole_nonce_space() {
    for count in [1u32, 2, 3, 4, 64, 1000] {
        let parts: Vec<NoncePartition> = (0..count)
            .map(|i| NoncePartition::new(i, count).unwrap())
            .collect();
        assert_eq!(parts[0].start, 0);
        assert_eq!(parts[count as usize - 1].end, u64::MAX);
        for w in parts.windows(2) {
            assert!(w[0].end < w[1].start, "partitions overlap at count {count}");
            assert_eq!(w[0].end + 1, w[1].start, "a gap at count {count}");
        }
        // Membership is exactly the range.
        let p = parts[0];
        assert!(p.contains(p.start) && p.contains(p.end));
        if count > 1 {
            assert!(!p.contains(p.end + 1));
        }
    }
    assert_eq!(NoncePartition::new(0, 0), None);
    assert_eq!(NoncePartition::new(4, 4), None);
    assert_eq!(NoncePartition::whole().width(), u64::MAX);
}

// ============================== positive ==============================

#[test]
fn the_handshake_authorizes_subscribes_and_delivers_a_job() {
    let mut f = fixture("handshake", 1);
    let now = t0() + 600;
    let id = f.pool.open_session("127.0.0.1", now).unwrap();

    let ack = f.pool.hello(id, "veltris-miner/1", now).unwrap();
    match ack {
        Message::HelloAck {
            server_version,
            network,
            chain_id,
            session_id,
            ..
        } => {
            assert_eq!(server_version, POOL_PROTOCOL_VERSION);
            assert_eq!(network, NET.to_byte());
            assert_eq!(chain_id, MAGIC);
            assert_eq!(session_id, id);
        }
        other => panic!("expected a HelloAck, got {other:?}"),
    }

    // A job requires a partition, which requires authorization.
    assert_eq!(
        f.pool.subscribe(id, now).unwrap_err(),
        PoolError::Unauthorized
    );
    let cred = Credential::new(&token("rig-1")).unwrap();
    assert_eq!(f.pool.authorize(id, "RIG-1", &cred, now).unwrap(), "rig-1");
    let part = f.pool.subscribe(id, now).unwrap();
    assert_eq!(part.index, 0);
    assert_eq!(part.count, 4);

    let job = f.pool.next_job(id, now).unwrap();
    assert_eq!(job.session, id);
    assert_eq!(job.height, 1);
    assert_eq!(job.partition, part);
    assert_eq!(f.pool.jobs().len(), 1);
    assert_eq!(f.pool.session_infos()[0].worker.as_deref(), Some("rig-1"));
    // Subscribing again is idempotent — it does not consume a second partition.
    assert_eq!(f.pool.subscribe(id, now).unwrap(), part);
}

#[test]
fn jobs_come_only_from_the_phase_114_template_builder() {
    let mut f = fixture("jobsrc", 2);
    let now = t0() + 600;
    f.pay(7, 300_000);
    let id = f.connect("rig-1", now);
    let job = f.job(id, now);

    // The identical builder over the identical state produces the identical
    // candidate: nothing about the job is invented by the pool.
    let direct = direct_builder()
        .build(&f.pool.node().chain, &f.pool.node().mempool, now)
        .unwrap();

    assert_eq!(job.merkle_root, direct.merkle_root);
    assert_eq!(job.height, direct.height);
    assert_eq!(job.parent_hash, direct.prev_hash);
    assert_eq!(job.timestamp, direct.timestamp);
    assert_eq!(job.nbits, direct.nbits);
    assert_eq!(job.network_target, direct.target);
    assert_eq!(job.binding, direct.binding);
    // The queued payment is really in the candidate.
    assert_eq!(direct.body.transactions.len(), 2);
}

#[test]
fn two_workers_share_a_template_identity_but_never_a_partition() {
    let mut f = fixture("twoworkers", 1);
    let now = t0() + 600;
    let a = f.connect("rig-a", now);
    let b = f.connect("rig-b", now);
    let ja = f.job(a, now);
    let jb = f.job(b, now);

    // The same generation: identical parent, Merkle root, timestamp, nBits and
    // network target — the header is never extended per miner.
    assert_eq!(ja.generation, jb.generation);
    assert_eq!(ja.merkle_root, jb.merkle_root);
    assert_eq!(ja.parent_hash, jb.parent_hash);
    assert_eq!(ja.timestamp, jb.timestamp);
    assert_eq!(ja.nbits, jb.nbits);
    assert_eq!(ja.network_target, jb.network_target);

    // Disjoint search space.
    assert_ne!(ja.partition.index, jb.partition.index);
    assert!(ja.partition.end < jb.partition.start || jb.partition.end < ja.partition.start);

    // Closing a session returns its partition to the pool.
    f.pool.close_session(a);
    let c = f.connect("rig-c", now);
    assert_eq!(
        f.pool.sessions().get(c).unwrap().partition.unwrap().index,
        0
    );
}

#[test]
fn a_valid_share_is_credited_its_exact_integer_work() {
    let mut f = fixture("share", 1);
    let now = t0() + 600;
    let id = f.connect("rig-1", now);
    let (job, nonce, outcome) = f.submit_share_only(id, now);

    let expected = share_work(job.share_target).unwrap();
    match outcome {
        ShareOutcome::Share { work, accepted } => {
            assert_eq!(work, expected);
            assert_eq!(accepted, 1);
        }
        other => panic!("expected a plain share, got {other:?}"),
    }
    let w = f.pool.worker_stats("rig-1").unwrap();
    assert_eq!(w.accepted, 1);
    assert_eq!(w.rejected, 0);
    assert_eq!(w.work, expected);
    assert_eq!(w.last_share_time, now);
    assert_eq!(f.pool.accounting().totals().accepted, 1);
    assert_eq!(f.pool.accounting().totals().work, expected);

    // The share really satisfies the target it was credited at, and it really is
    // not a block.
    let view = f.view(&job);
    let digest = view.pow_hash(&ctx(), nonce);
    assert!(crate::pow_compare::hash_meets_target(
        &digest,
        job.share_target
    ));
    assert!(!crate::pow_compare::hash_meets_target(
        &digest,
        job.network_target
    ));
    assert_eq!(f.pool.node().chain.economic_tip().height, 0);
}

#[test]
fn a_network_solution_connects_the_block_through_the_existing_path() {
    let mut f = fixture("block", 2);
    let now = t0() + 600;
    f.pay(7, 250_000);
    let id = f.connect("rig-1", now);
    let before = f.pool.node().chain.economic_tip().height;
    let (job, nonce, outcome) = f.submit_block(id, now);

    let (height, hash) = match outcome {
        ShareOutcome::Block {
            height,
            hash,
            outcome,
            ..
        } => {
            assert_eq!(outcome, ConnectOutcome::Extended { new_height: 1 });
            (height, hash)
        }
        other => panic!("expected a block, got {other:?}"),
    };
    assert_eq!(height, before + 1);
    assert_eq!(f.pool.node().chain.economic_tip().height, 1);
    assert_eq!(f.pool.node().chain.economic_tip().hash, hash);

    // Exactly once: the accounting records one accepted solution.
    assert_eq!(f.pool.accounting().totals().blocks_found, 1);
    assert_eq!(f.pool.block_solutions().len(), 1);
    let sol = &f.pool.block_solutions()[0];
    assert_eq!(sol.worker, "rig-1");
    assert_eq!(sol.nonce, nonce);
    assert_eq!(sol.job_id, job.id);
    assert!(sol.accepted);
    assert_eq!(f.pool.worker_stats("rig-1").unwrap().blocks_found, 1);

    // The block carries the queued payment, and the mempool was resynchronized
    // through the existing API rather than by hand.
    let body = f.pool.node().chain.body_by_hash(&hash).unwrap();
    assert_eq!(body.transactions.len(), 2);
    assert_eq!(f.pool.node().mempool.len(), 0);
    assert_eq!(f.pool.node().mempool.confirmed_height(), 1);
}

#[test]
fn the_configured_payout_address_is_what_the_coinbase_pays() {
    let mut f = fixture("payout", 1);
    let now = t0() + 600;
    let id = f.connect("rig-1", now);
    let (_, _, outcome) = f.submit_block(id, now);
    let hash = match outcome {
        ShareOutcome::Block { hash, .. } => hash,
        other => panic!("expected a block, got {other:?}"),
    };
    let body = f.pool.node().chain.body_by_hash(&hash).unwrap();
    let coinbase = &body.transactions[0];
    assert_eq!(coinbase.outputs.len(), 1);
    assert_eq!(coinbase.outputs[0].pkh, addr_of(POOL_KEY).pkh());
    assert_eq!(
        coinbase.outputs[0].output_type,
        addr_of(POOL_KEY).output_type()
    );
    assert_eq!(coinbase.outputs[0].amount, block_subsidy(1));
    // No wallet, and no key, was involved: a payout address is a locking
    // identity, nothing more.
    assert_eq!(f.pool.payout_address().pkh(), addr_of(POOL_KEY).pkh());
}

#[test]
fn the_share_target_obeys_the_safety_floor_and_the_network_target() {
    let network = U256::pow2(240);
    let ceiling = U256::pow2(250);

    // Easier than the floor is clamped back to the floor.
    assert_eq!(
        effective_share_target(U256::pow2(255), ceiling, network),
        ceiling
    );
    // Between floor and network is kept.
    assert_eq!(
        effective_share_target(U256::pow2(245), ceiling, network),
        U256::pow2(245)
    );
    // Harder than the network is clamped up: a share is never rarer than a block.
    assert_eq!(
        effective_share_target(U256::pow2(200), ceiling, network),
        network
    );
    // And when the network itself is easier than the floor, the network wins.
    assert_eq!(
        effective_share_target(U256::pow2(200), ceiling, U256::pow2(254)),
        U256::pow2(254)
    );

    // The live pool applies the same rule to the job it issues.
    let mut cfg = pool_config();
    cfg.share_target = U256::MAX;
    cfg.max_share_target = U256::pow2(255);
    let mut f = fixture_with("floor", 1, cfg);
    let now = t0() + 600;
    let id = f.connect("rig-1", now);
    let job = f.job(id, now);
    assert_eq!(job.share_target, U256::pow2(255));
    assert!(job.share_target >= job.network_target);
}

#[test]
fn a_new_block_replaces_every_outstanding_job() {
    let mut f = fixture("newblock", 1);
    let now = t0() + 600;
    let a = f.connect("rig-a", now);
    let b = f.connect("rig-b", now);
    let old = f.job(a, now);
    let gen_before = f.pool.generation();

    let (_, _, out) = f.submit_block(b, now);
    assert!(matches!(out, ShareOutcome::Block { .. }));

    // The old job is stale by binding, and a fresh generation is cut.
    let binding = f.pool.state_binding();
    assert!(old.is_stale(&binding));
    let fresh = f.job(a, now + 1);
    assert!(fresh.generation > gen_before);
    assert_ne!(fresh.parent_hash, old.parent_hash);
    assert_eq!(fresh.height, old.height + 1);
    assert!(!fresh.is_stale(&f.pool.state_binding()));
}

#[test]
fn a_mempool_change_replaces_the_job() {
    let mut f = fixture("mempoolchange", 2);
    let now = t0() + 600;
    let id = f.connect("rig-1", now);
    let before = f.job(id, now);
    assert_eq!(before.merkle_root, f.job(id, now).merkle_root);
    let gen_at = f.pool.generation();

    f.pay(7, 100_000);

    assert!(before.is_stale(&f.pool.state_binding()));
    let after = f.job(id, now);
    assert_eq!(after.generation, gen_at + 1);
    assert_ne!(after.merkle_root, before.merkle_root);
    assert_eq!(after.parent_hash, before.parent_hash);
    // Same parent, so outstanding work is not abandoned wholesale.
    match f.pool.job_message(&after) {
        Message::NewMiningJob { clean_jobs, .. } => assert!(!clean_jobs),
        other => panic!("expected a job message, got {other:?}"),
    }
}

#[test]
fn a_reorganization_replaces_the_job() {
    let mut f = fixture("reorg", 1);
    let now = t0() + 600;
    let id = f.connect("rig-1", now);
    let (_, _, out) = f.submit_block(id, now);
    assert!(matches!(out, ShareOutcome::Block { .. }));
    let job_on_a = f.job(id, now);
    assert_eq!(f.pool.node().chain.economic_tip().height, 1);

    // A heavier branch: two coinbase-only blocks from genesis.
    let s = spec();
    let g = s.header();
    let mut parent = g;
    let mut parent_hash = f.pool.node().chain.genesis_hash();
    let mut ancestors = vec![g.timestamp];
    let mut last = parent_hash;
    for h in 1..=2u64 {
        let (ser, header, hash, ts) = mine_side(&s, &parent, parent_hash, &ancestors, h);
        f.pool
            .node_mut()
            .chain
            .connect_block(&ser, side_body(h))
            .unwrap();
        ancestors.push(ts);
        parent = header;
        parent_hash = hash;
        last = hash;
    }
    assert_eq!(f.pool.node().chain.economic_tip().height, 2);
    assert_eq!(f.pool.node().chain.economic_tip().hash, last);

    // The mempool follows the chain through the existing resync API.
    let tip = f.pool.node().chain.economic_tip();
    let utxos = f.pool.node().chain.utxo_set().clone();
    f.pool
        .node_mut()
        .mempool
        .update_chain(utxos, tip.height, &[], &[]);

    assert!(job_on_a.is_stale(&f.pool.state_binding()));
    let after = f.job(id, now + 10);
    assert_eq!(after.parent_hash, last);
    assert_eq!(after.height, 3);
    match f.pool.job_message(&after) {
        Message::NewMiningJob { clean_jobs, .. } => assert!(clean_jobs),
        other => panic!("expected a job message, got {other:?}"),
    }
}

#[test]
fn operator_changes_invalidate_outstanding_jobs() {
    let now = t0() + 600;

    // A payout change: work already handed out pays the old address.
    let mut f = fixture("payoutchange", 1);
    let id = f.connect("rig-1", now);
    let old = f.job(id, now);
    f.pool.set_payout_address(&addr_of(31).encode()).unwrap();
    assert_eq!(f.pool.jobs().len(), 0);
    assert!(f.pool.jobs().is_retired(old.id));
    assert_eq!(
        f.pool
            .submit_share(id, old.id, old.partition.index, old.partition.start, now)
            .unwrap_err(),
        PoolError::ExpiredJob { job_id: old.id }
    );
    let fresh = f.job(id, now);
    assert_ne!(fresh.merkle_root, old.merkle_root);
    let (_, _, out) = f.submit_block(id, now);
    let hash = match out {
        ShareOutcome::Block { hash, .. } => hash,
        other => panic!("expected a block, got {other:?}"),
    };
    let body = f.pool.node().chain.body_by_hash(&hash).unwrap();
    assert_eq!(body.transactions[0].outputs[0].pkh, pkh_of(31));

    // A share-target change, and an explicit operator refresh.
    let mut g = fixture("targetchange", 1);
    let id = g.connect("rig-1", now);
    let j = g.job(id, now);
    g.pool.set_share_target(U256::pow2(250));
    assert!(g.pool.jobs().is_retired(j.id));
    let j2 = g.job(id, now);
    // 2^250 is *harder* than the network target, so the clamp raises it to the
    // network target — the change took effect, under the documented rule.
    assert_ne!(j2.share_target, j.share_target);
    assert_eq!(j2.share_target, j2.network_target);
    g.pool.force_refresh();
    assert!(g.pool.jobs().is_retired(j2.id));
    assert_eq!(g.pool.jobs().len(), 0);
}

#[test]
fn status_sessions_jobs_and_snapshots_are_safe_and_deterministic() {
    let mut f = fixture("status", 1);
    let now = t0() + 600;
    let a = f.connect("rig-a", now);
    let b = f.connect("rig-b", now);
    f.submit_share_only(a, now);
    f.submit_share_only(b, now);

    let s1 = f.pool.status(now);
    let s2 = f.pool.status(now);
    assert_eq!(s1, s2);
    assert_eq!(s1.network, "testnet");
    assert_eq!(s1.chain_id, MAGIC);
    assert_eq!(s1.payout_address, addr_of(POOL_KEY).encode());
    assert_eq!(s1.sessions, 2);
    assert_eq!(s1.authorized_sessions, 2);
    assert_eq!(s1.workers, 2);
    assert_eq!(s1.totals.accepted, 2);
    assert!(s1.network_target.is_some());
    assert!(!s1.shutting_down);

    assert_eq!(f.pool.session_infos(), f.pool.session_infos());
    assert_eq!(f.pool.authorized_workers(), vec!["rig-a", "rig-b"]);
    let jobs = f.pool.job_infos();
    assert_eq!(jobs.len(), 2);
    assert!(jobs.iter().all(|j| !j.stale));

    let snap = f.pool.snapshot(now);
    assert_eq!(snap, f.pool.snapshot(now));
    assert_eq!(snap.workers.len(), 2);
    assert_eq!(snap.note, super::accounting::SNAPSHOT_NOTE);
    assert!(snap.note.contains("not an owed or transmitted payment"));
    // Equal work, so equal ppm, and the two halves account for everything.
    assert_eq!(snap.workers[0].share_ppm, snap.workers[1].share_ppm);
    assert_eq!(snap.workers[0].share_ppm, 500_000);
    assert_eq!(
        crate::chain_work::add_work(snap.workers[0].work, snap.workers[1].work),
        snap.total_work
    );
    // No status view carries a credential.
    let printed = format!("{:?}{:?}{:?}", s1, f.pool.session_infos(), snap);
    assert!(!printed.contains(&format!("{:?}", token("rig-a"))));
}

// ============================== negative ==============================

#[test]
fn a_job_and_a_share_both_require_authorization() {
    let mut f = fixture("unauth", 1);
    let now = t0() + 600;
    let id = f.pool.open_session("127.0.0.1", now).unwrap();
    f.pool.hello(id, "m", now).unwrap();

    assert_eq!(
        f.pool.subscribe(id, now).unwrap_err(),
        PoolError::Unauthorized
    );
    assert_eq!(
        f.pool.next_job(id, now).unwrap_err(),
        PoolError::Unauthorized
    );
    assert_eq!(
        f.pool.submit_share(id, 1, 0, 0, now).unwrap_err(),
        PoolError::Unauthorized
    );
    // Authorized but not subscribed: still no job and no share.
    let cred = Credential::new(&token("rig-1")).unwrap();
    f.pool.authorize(id, "rig-1", &cred, now).unwrap();
    assert_eq!(
        f.pool.next_job(id, now).unwrap_err(),
        PoolError::NotSubscribed
    );
    assert_eq!(
        f.pool.submit_share(id, 1, 0, 0, now).unwrap_err(),
        PoolError::NotSubscribed
    );
    assert_eq!(f.pool.accounting().totals().accepted, 0);
}

#[test]
fn bad_credentials_are_refused_and_repeated_failures_block_the_address() {
    let mut f = fixture("badauth", 1);
    let now = t0() + 600;
    let id = f.pool.open_session("10.0.0.9", now).unwrap();
    f.pool.hello(id, "m", now).unwrap();

    let wrong = Credential::new(&[0u8; 32]).unwrap();
    // Three failures (the testing bound) then the address is blocked.
    for _ in 0..3 {
        assert_eq!(
            f.pool.authorize(id, "rig-1", &wrong, now).unwrap_err(),
            PoolError::AuthenticationFailed
        );
    }
    assert_eq!(f.pool.throttle().failures("10.0.0.9"), 3);
    match f.pool.authorize(id, "rig-1", &wrong, now).unwrap_err() {
        PoolError::TooManyAuthFailures { retry_after_secs } => assert!(retry_after_secs > 0),
        other => panic!("expected a throttle, got {other:?}"),
    }
    // Even the *correct* credential is refused while blocked.
    let right = Credential::new(&token("rig-1")).unwrap();
    assert!(matches!(
        f.pool.authorize(id, "rig-1", &right, now).unwrap_err(),
        PoolError::TooManyAuthFailures { .. }
    ));
    // After the backoff it succeeds, and the record is cleared.
    let later = now + 31;
    assert_eq!(
        f.pool.authorize(id, "rig-1", &right, later).unwrap(),
        "rig-1"
    );
    assert_eq!(f.pool.throttle().failures("10.0.0.9"), 0);

    // An unknown worker is refused exactly like a wrong secret.
    let other = f.pool.open_session("10.0.0.10", now).unwrap();
    f.pool.hello(other, "m", now).unwrap();
    assert_eq!(
        f.pool.authorize(other, "ghost", &right, now).unwrap_err(),
        PoolError::AuthenticationFailed
    );
}

#[test]
fn worker_names_are_canonicalized_and_bounded() {
    assert_eq!(canonical_worker_name("  RIG-1 ", 32).unwrap(), "rig-1");
    assert_eq!(canonical_worker_name("a.b_c-1", 32).unwrap(), "a.b_c-1");
    assert_eq!(canonical_worker_name("   ", 32), Err(NameError::Empty));
    assert_eq!(
        canonical_worker_name("rig 1", 32),
        Err(NameError::BadCharacter)
    );
    assert_eq!(
        canonical_worker_name("rig/1", 32),
        Err(NameError::BadCharacter)
    );
    assert_eq!(
        canonical_worker_name(&"x".repeat(33), 32),
        Err(NameError::TooLong { got: 33, max: 32 })
    );

    let mut f = fixture("names", 1);
    let now = t0() + 600;
    let id = f.pool.open_session("127.0.0.1", now).unwrap();
    f.pool.hello(id, "m", now).unwrap();
    let cred = Credential::new(&token("rig-1")).unwrap();
    assert_eq!(
        f.pool.authorize(id, "rig 1", &cred, now).unwrap_err(),
        PoolError::InvalidWorkerName(NameError::BadCharacter)
    );
    // The canonical form is what accrues in accounting.
    let cred = Credential::new(&token("rig-1")).unwrap();
    f.pool.authorize(id, "  RIG-1  ", &cred, now).unwrap();
    assert_eq!(
        f.pool.sessions().get(id).unwrap().worker.as_deref(),
        Some("rig-1")
    );
}

#[test]
fn the_duplicate_session_policy_is_explicit_and_bounded() {
    let mut f = fixture("dupsession", 1);
    let now = t0() + 600;
    // The policy: several rigs may share a worker name, up to the bound (2).
    let _a = f.connect("rig-1", now);
    let _b = f.connect("rig-1", now);
    assert_eq!(f.pool.sessions().count_worker("rig-1"), 2);

    let c = f.pool.open_session("127.0.0.1", now).unwrap();
    f.pool.hello(c, "m", now).unwrap();
    let cred = Credential::new(&token("rig-1")).unwrap();
    assert_eq!(
        f.pool.authorize(c, "rig-1", &cred, now).unwrap_err(),
        PoolError::DuplicateSession {
            existing: 2,
            max: 2
        }
    );
    // Each session still accrues to the one worker record.
    assert_eq!(f.pool.worker_stats("rig-1").unwrap().sessions, 2);
}

#[test]
fn unknown_expired_and_stale_jobs_are_distinguished() {
    let mut f = fixture("jobstates", 2);
    let now = t0() + 600;
    let id = f.connect("rig-1", now);
    let job = f.job(id, now);
    let n = job.partition.start;

    // Never issued.
    assert_eq!(
        f.pool.submit_share(id, 9999, 0, n, now).unwrap_err(),
        PoolError::UnknownJob { job_id: 9999 }
    );
    // Another session's job is not this session's job.
    let other = f.connect("rig-2", now);
    let theirs = f.job(other, now);
    assert_eq!(
        f.pool
            .submit_share(id, theirs.id, job.partition.index, n, now)
            .unwrap_err(),
        PoolError::UnknownJob { job_id: theirs.id }
    );
    // Past its lifetime (60s under the testing bounds).
    assert_eq!(
        f.pool
            .submit_share(id, job.id, job.partition.index, n, now + 61)
            .unwrap_err(),
        PoolError::ExpiredJob { job_id: job.id }
    );
    // The template moved under it.
    f.pay(7, 100_000);
    assert_eq!(
        f.pool
            .submit_share(id, job.id, job.partition.index, n, now)
            .unwrap_err(),
        PoolError::StaleJob { job_id: job.id }
    );
    // Every refusal is accounted under its own classification, and none of them
    // credited work.
    let w = f.pool.worker_stats("rig-1").unwrap();
    assert_eq!(w.accepted, 0);
    assert_eq!(w.work, U256::ZERO);
    assert_eq!(w.rejected_as(RejectReason::UnknownJob), 2);
    assert_eq!(w.rejected_as(RejectReason::ExpiredJob), 1);
    assert_eq!(w.rejected_as(RejectReason::Stale), 1);
    assert_eq!(w.stale, 2); // stale and expired both count as stale work
}

#[test]
fn a_stale_solution_never_moves_the_chain() {
    let mut f = fixture("stalesolution", 2);
    let now = t0() + 600;
    let a = f.connect("rig-a", now);
    let b = f.connect("rig-b", now);

    // A's job, solved to the network target but held back.
    let job = f.job(a, now);
    let view = f.view(&job);
    let winning = view.solve(&ctx(), view.network_target, HASHES).unwrap();

    // Meanwhile B finds a block, so A's job is stale.
    let (_, _, out) = f.submit_block(b, now);
    assert!(matches!(out, ShareOutcome::Block { .. }));
    let tip = f.pool.node().chain.economic_tip();
    let mempool_len = f.pool.node().mempool.len();
    let blocks = f.pool.accounting().totals().blocks_found;

    assert_eq!(
        f.pool
            .submit_share(a, job.id, job.partition.index, winning, now)
            .unwrap_err(),
        PoolError::StaleJob { job_id: job.id }
    );
    // Nothing moved: not the chain, not the mempool, not the block count.
    assert_eq!(f.pool.node().chain.economic_tip(), tip);
    assert_eq!(f.pool.node().mempool.len(), mempool_len);
    assert_eq!(f.pool.accounting().totals().blocks_found, blocks);
    assert_eq!(f.pool.worker_stats("rig-a").unwrap().accepted, 0);
}

#[test]
fn a_duplicate_share_is_never_credited_twice() {
    let mut f = fixture("dupshare", 1);
    let now = t0() + 600;
    let id = f.connect("rig-1", now);
    let (job, nonce, _) = f.submit_share_only(id, now);
    let work_after_first = f.pool.accounting().totals().work;

    assert_eq!(
        f.pool
            .submit_share(id, job.id, job.partition.index, nonce, now)
            .unwrap_err(),
        PoolError::DuplicateShare {
            job_id: job.id,
            nonce
        }
    );
    assert_eq!(f.pool.accounting().totals().work, work_after_first);
    assert_eq!(f.pool.accounting().totals().accepted, 1);
    assert_eq!(f.pool.accounting().totals().duplicate, 1);
    assert_eq!(f.pool.worker_stats("rig-1").unwrap().duplicate, 1);
    assert_eq!(f.pool.worker_stats("rig-1").unwrap().accepted, 1);

    // A rejected nonce is remembered too, so it cannot be replayed either.
    let mut miss = None;
    let view = f.view(&job);
    let mut n = job.partition.start;
    for _ in 0..HASHES {
        if n != nonce
            && !crate::pow_compare::hash_meets_target(&view.pow_hash(&ctx(), n), job.share_target)
        {
            miss = Some(n);
            break;
        }
        n += 1;
    }
    let bad = miss.expect("a missing nonce exists");
    assert!(
        f.pool
            .submit_share(id, job.id, job.partition.index, bad, now)
            .is_err()
    );
    assert_eq!(
        f.pool
            .submit_share(id, job.id, job.partition.index, bad, now)
            .unwrap_err(),
        PoolError::DuplicateShare {
            job_id: job.id,
            nonce: bad
        }
    );
}

#[test]
fn a_nonce_outside_the_partition_or_below_the_target_is_refused() {
    let mut f = fixture("badnonce", 1);
    let now = t0() + 600;
    let a = f.connect("rig-a", now);
    let b = f.connect("rig-b", now);
    let ja = f.job(a, now);
    let jb = f.job(b, now);

    // A nonce from another miner's partition.
    let intruder = jb.partition.start;
    assert_eq!(
        f.pool
            .submit_share(a, ja.id, ja.partition.index, intruder, now)
            .unwrap_err(),
        PoolError::InvalidNonceRange {
            nonce: intruder,
            start: ja.partition.start,
            end: ja.partition.end
        }
    );
    // Echoing someone else's partition index does not help.
    assert!(matches!(
        f.pool
            .submit_share(a, ja.id, jb.partition.index, ja.partition.start, now)
            .unwrap_err(),
        PoolError::InvalidNonceRange { .. }
    ));

    // A nonce inside the partition whose digest misses the share target.
    let view = f.view(&ja);
    let mut miss = None;
    let mut n = ja.partition.start;
    for _ in 0..HASHES {
        if !crate::pow_compare::hash_meets_target(&view.pow_hash(&ctx(), n), ja.share_target) {
            miss = Some(n);
            break;
        }
        n += 1;
    }
    let miss = miss.expect("a missing nonce exists");
    assert_eq!(
        f.pool
            .submit_share(a, ja.id, ja.partition.index, miss, now)
            .unwrap_err(),
        PoolError::ShareBelowTarget {
            job_id: ja.id,
            nonce: miss
        }
    );
    assert_eq!(f.pool.worker_stats("rig-a").unwrap().accepted, 0);
    assert_eq!(
        f.pool
            .worker_stats("rig-a")
            .unwrap()
            .rejected_as(RejectReason::BelowTarget),
        1
    );
}

#[test]
fn a_miner_cannot_supply_a_hash_a_target_or_a_block() {
    // The submission message has exactly three fields, none of which is a
    // digest, a target, or a serialized block — the protocol offers no way to
    // assert work rather than prove it.
    let msg = Message::SubmitShare {
        job_id: 1,
        partition: 2,
        nonce: 3,
    };
    let frame = encode(&msg);
    assert_eq!(frame.len(), protocol::FRAME_PREFIX_LEN + 8 + 4 + 8);
    // And no client message is large enough to carry a block or a target table.
    for m in every_message()
        .into_iter()
        .filter(|m| m.is_client_message())
    {
        let payload = &encode(&m)[protocol::FRAME_PREFIX_LEN..];
        assert!(payload.len() < 64, "a client message is small by design");
    }

    // The pool computes the digest itself, from the job it issued.
    let mut f = fixture("nohash", 1);
    let now = t0() + 600;
    let id = f.connect("rig-1", now);
    let job = f.job(id, now);
    let view = f.view(&job);
    let nonce = view.solve_share_only(&ctx(), HASHES).unwrap();
    assert_eq!(job.pow_hash(nonce), view.pow_hash(&ctx(), nonce));
}

#[test]
fn an_invalid_or_foreign_payout_address_is_refused() {
    let mut cfg = pool_config();
    cfg.payout_address = "not-an-address".into();
    let dir = tmpdir("badpayout");
    let chain = EconomicChain::open(chain_config(1), &dir).unwrap();
    let mempool = Mempool::new(MempoolConfig::default(), MAGIC);
    let err = Pool::new(cfg, PoolNode { chain, mempool }, t0())
        .map(|_| ())
        .unwrap_err();
    assert!(matches!(err, PoolError::PayoutAddress(_)));

    let mut cfg = pool_config();
    cfg.payout_address = Address::p2pkh(AddressNetwork::Mainnet, pkh_of(POOL_KEY)).encode();
    let dir = tmpdir("wrongnetpayout");
    let chain = EconomicChain::open(chain_config(1), &dir).unwrap();
    let mempool = Mempool::new(MempoolConfig::default(), MAGIC);
    assert_eq!(
        Pool::new(cfg, PoolNode { chain, mempool }, t0())
            .map(|_| ())
            .unwrap_err(),
        PoolError::WrongNetwork {
            expected: "testnet",
            got: "mainnet"
        }
    );

    // The same rule guards a live change.
    let mut f = fixture("changepayout", 1);
    assert!(matches!(
        f.pool.set_payout_address("nope").unwrap_err(),
        PoolError::PayoutAddress(_)
    ));
    assert!(matches!(
        f.pool
            .set_payout_address(&Address::p2pkh(AddressNetwork::Mainnet, pkh_of(3)).encode())
            .unwrap_err(),
        PoolError::WrongNetwork { .. }
    ));
    // And the old address still stands.
    assert_eq!(f.pool.payout_address().pkh(), addr_of(POOL_KEY).pkh());
}

#[test]
fn every_remote_driven_structure_is_bounded() {
    let now = t0() + 600;

    // Sessions: global and per-address.
    let mut f = fixture("caps", 1);
    for i in 0..4 {
        f.pool
            .open_session("1.1.1.1", now)
            .unwrap_or_else(|e| panic!("session {i} should open: {e:?}"));
    }
    assert!(matches!(
        f.pool.open_session("1.1.1.1", now).unwrap_err(),
        PoolError::ResourceLimit {
            what: "sessions_per_addr",
            ..
        }
    ));
    for _ in 0..4 {
        f.pool.open_session("2.2.2.2", now).unwrap();
    }
    assert!(matches!(
        f.pool.open_session("3.3.3.3", now).unwrap_err(),
        PoolError::ResourceLimit {
            what: "sessions",
            ..
        }
    ));

    // Partitions: four in the test configuration.
    let mut g = fixture("partcap", 1);
    for i in 0..4 {
        g.connect(&format!("rig-{i}"), now);
    }
    let extra = g.pool.open_session("127.0.0.2", now).unwrap();
    g.pool.hello(extra, "m", now).unwrap();
    let cred = Credential::new(&token("rig-x")).unwrap();
    g.pool.authorize(extra, "rig-x", &cred, now).unwrap();
    assert!(matches!(
        g.pool.subscribe(extra, now).unwrap_err(),
        PoolError::ResourceLimit {
            what: "partitions",
            ..
        }
    ));

    // Jobs: the table evicts the oldest beyond the bound.
    let mut h = fixture("jobcap", 1);
    let id = h.connect("rig-1", now);
    let first = h.job(id, now);
    for _ in 0..20 {
        h.job(id, now);
    }
    assert_eq!(h.pool.jobs().len(), h.pool.limits().max_jobs);
    assert!(h.pool.jobs().is_retired(first.id));

    // Duplicate memory per job. Only losing nonces are submitted, so the chain
    // never moves and the job stays live for the whole sequence.
    let mut k = fixture("noncecap", 1);
    let id = k.connect("rig-1", now);
    let job = k.job(id, now);
    let view = k.view(&job);
    let losers = losing_nonces(
        &view,
        job.share_target,
        k.pool.limits().max_nonces_per_job + 1,
    );
    for n in losers.iter().take(k.pool.limits().max_nonces_per_job) {
        assert!(matches!(
            k.pool
                .submit_share(id, job.id, job.partition.index, *n, now)
                .unwrap_err(),
            PoolError::ShareBelowTarget { .. }
        ));
    }
    assert!(matches!(
        k.pool
            .submit_share(
                id,
                job.id,
                job.partition.index,
                losers[k.pool.limits().max_nonces_per_job],
                now
            )
            .unwrap_err(),
        PoolError::ResourceLimit {
            what: "nonces_per_job",
            ..
        }
    ));
    assert_eq!(
        k.pool.jobs().nonce_count(job.id),
        k.pool.limits().max_nonces_per_job
    );

    // The rate window.
    let mut r = fixture("rate", 1);
    let id = r.pool.open_session("127.0.0.1", now).unwrap();
    for _ in 0..r.pool.limits().max_requests_per_window {
        r.pool.note_request(id, now).unwrap();
    }
    assert!(matches!(
        r.pool.note_request(id, now).unwrap_err(),
        PoolError::ResourceLimit {
            what: "requests_per_window",
            ..
        }
    ));
    // A new window resets it.
    r.pool.note_request(id, now + 11).unwrap();

    // The outbound queue.
    let mut o = fixture("queue", 1);
    let id = o.connect("rig-1", now);
    let depth = o.pool.limits().max_outbound_queue;
    let s = o.pool.sessions.get_mut(id).unwrap();
    for _ in 0..depth {
        s.push_outbound(Message::Ping { token: 0 }, depth).unwrap();
    }
    assert!(matches!(
        s.push_outbound(Message::Ping { token: 0 }, depth)
            .unwrap_err(),
        PoolError::ResourceLimit {
            what: "outbound_queue",
            ..
        }
    ));
    assert_eq!(s.drain_outbound().len(), depth);

    // The worker table: at the bound a new name is refused, never evicted, so
    // credited work can never be silently erased.
    let mut acc = Accounting::new(now, 1, 4);
    acc.credit_share("a", 1, U256::from_u64(5), now);
    acc.credit_share("b", 1, U256::from_u64(5), now);
    assert_eq!(acc.worker_count(), 1);
    assert!(acc.worker("a").is_some());
    assert!(acc.worker("b").is_none());
}

#[test]
fn deadlines_close_sessions() {
    let mut f = fixture("deadlines", 1);
    let now = t0() + 600;
    // Handshake: opened but never authorized.
    let idle = f.pool.open_session("127.0.0.1", now).unwrap();
    let live = f.connect("rig-1", now);
    let expired = f.pool.expire_sessions(now + 6);
    assert_eq!(expired.len(), 1);
    assert_eq!(expired[0].0, idle);
    assert_eq!(expired[0].1, PoolError::HandshakeTimeout);
    assert!(f.pool.sessions().get(idle).is_none());
    assert!(f.pool.sessions().get(live).is_some());

    // Idle: authorized, then silent past the bound.
    f.job(live, now);
    let expired = f.pool.expire_sessions(now + 31);
    assert_eq!(expired.len(), 1);
    assert_eq!(expired[0].0, live);
    assert!(matches!(
        expired[0].1,
        PoolError::ResourceLimit {
            what: "idle_timeout",
            ..
        }
    ));
    assert_eq!(f.pool.sessions().len(), 0);
    // Its jobs went with it.
    assert_eq!(f.pool.jobs().len(), 0);
}

#[test]
fn a_stopping_pool_refuses_everything() {
    let mut f = fixture("stopping", 1);
    let now = t0() + 600;
    let id = f.connect("rig-1", now);
    let job = f.job(id, now);
    f.pool.request_stop();
    assert!(f.pool.is_stopping());
    assert_eq!(
        f.pool.next_job(id, now).unwrap_err(),
        PoolError::ShuttingDown
    );
    assert_eq!(
        f.pool
            .submit_share(id, job.id, job.partition.index, job.partition.start, now)
            .unwrap_err(),
        PoolError::ShuttingDown
    );
    assert_eq!(
        f.pool.open_session("127.0.0.2", now).unwrap_err(),
        PoolError::ShuttingDown
    );
    assert!(f.pool.status(now).shutting_down);
}

// ============================== store ==============================

fn store_fixture(tag: &str) -> (Fixture, PathBuf, u64) {
    let mut f = fixture(tag, 1);
    let now = t0() + 600;
    let a = f.connect("rig-a", now);
    let b = f.connect("rig-b", now);
    f.submit_share_only(a, now);
    f.submit_share_only(b, now);
    let _ = f.pool.submit_share(a, 9999, 0, 0, now);
    let path = tmpdir(&format!("{tag}_store")).join("accounting.vpac");
    (f, path, now)
}

#[test]
fn accounting_round_trips_through_the_store() {
    let (f, path, _) = store_fixture("roundtrip");
    f.pool.save_accounting(&path).unwrap();
    let identity = f.pool.store_identity();
    let (got_identity, acc) = store::load(&path, f.pool.limits()).unwrap();
    assert_eq!(got_identity, identity);
    assert!(same_ledger(&acc, f.pool.accounting()));
    assert_eq!(
        store::commitment(&identity, &acc),
        f.pool.accounting_commitment()
    );
    // The image is canonical: the same ledger always yields the same bytes.
    assert_eq!(
        store::encode(&identity, &acc),
        store::encode(&identity, f.pool.accounting())
    );
    assert_eq!(&store::encode(&identity, &acc)[0..4], b"VPAC");

    // Delete makes the next open a fresh ledger.
    store::delete(&path).unwrap();
    store::delete(&path).unwrap(); // missing is success
    assert!(matches!(
        store::load(&path, f.pool.limits()).unwrap_err(),
        PoolError::Io(_)
    ));
}

#[test]
fn every_truncation_prefix_of_the_store_is_rejected() {
    let (f, path, _) = store_fixture("trunc");
    f.pool.save_accounting(&path).unwrap();
    let bytes = std::fs::read(&path).unwrap();
    assert!(bytes.len() > 200);
    for cut in 0..bytes.len() {
        let err = store::decode(&bytes[..cut], f.pool.limits())
            .expect_err("a truncated ledger must never decode");
        assert!(
            matches!(
                err,
                PoolError::AccountingCorruption(_) | PoolError::UnsupportedStoreVersion { .. }
            ),
            "prefix {cut} gave {err:?}"
        );
    }
    // The whole image still decodes.
    assert!(store::decode(&bytes, f.pool.limits()).is_ok());
}

#[test]
fn corruption_bad_magic_and_bad_version_are_distinguished() {
    let (f, path, _) = store_fixture("corrupt");
    f.pool.save_accounting(&path).unwrap();
    let good = std::fs::read(&path).unwrap();

    let mut bad_magic = good.clone();
    bad_magic[0] = b'X';
    assert_eq!(
        store::decode(&bad_magic, f.pool.limits()).unwrap_err(),
        PoolError::AccountingCorruption(CorruptReason::BadMagic)
    );

    let mut bad_version = good.clone();
    bad_version[4..8].copy_from_slice(&99u32.to_le_bytes());
    assert_eq!(
        store::decode(&bad_version, f.pool.limits()).unwrap_err(),
        PoolError::UnsupportedStoreVersion {
            got: 99,
            expected: store::STORE_VERSION
        }
    );

    // A flipped bit anywhere in the payload is caught by the digest, before any
    // field is interpreted.
    for at in [20usize, 60, good.len() - 40] {
        let mut flipped = good.clone();
        flipped[at] ^= 0x01;
        assert_eq!(
            store::decode(&flipped, f.pool.limits()).unwrap_err(),
            PoolError::AccountingCorruption(CorruptReason::Integrity),
            "byte {at}"
        );
    }
    // Trailing bytes are caught too.
    let mut extra = good.clone();
    let payload_len = extra.len() - 32;
    let digest = extra.split_off(payload_len);
    extra.extend_from_slice(&[0u8; 4]);
    extra.extend_from_slice(&digest);
    assert!(matches!(
        store::decode(&extra, f.pool.limits()).unwrap_err(),
        PoolError::AccountingCorruption(_)
    ));
}

#[test]
fn a_ledger_from_another_network_or_chain_is_refused() {
    let (f, path, _) = store_fixture("foreign");
    let mine = f.pool.store_identity();

    let foreign = StoreIdentity {
        network: AddressNetwork::Mainnet,
        chain_id: mine.chain_id,
        genesis: mine.genesis,
    };
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, store::encode(&foreign, f.pool.accounting())).unwrap();
    assert_eq!(
        store::load_for(&path, &mine, f.pool.limits()).unwrap_err(),
        PoolError::WrongNetwork {
            expected: "testnet",
            got: "mainnet"
        }
    );

    let other_chain = StoreIdentity {
        network: mine.network,
        chain_id: mine.chain_id,
        genesis: [0xEE; 32],
    };
    std::fs::write(&path, store::encode(&other_chain, f.pool.accounting())).unwrap();
    assert_eq!(
        store::load_for(&path, &mine, f.pool.limits()).unwrap_err(),
        PoolError::WrongNetwork {
            expected: "testnet",
            got: "another chain"
        }
    );
}

#[test]
fn the_store_lock_is_exclusive() {
    let dir = tmpdir("lock");
    let path = dir.join("accounting.vpac");
    let first = store::StoreLock::acquire(&path).unwrap();
    assert_eq!(
        store::StoreLock::acquire(&path).map(|_| ()).unwrap_err(),
        PoolError::LockContention
    );
    drop(first);
    // Released, so it can be taken again.
    let _second = store::StoreLock::acquire(&path).unwrap();
}

/// Phase 127 M3R / PE-5, at the fourth lock site.
#[test]
fn a_store_lock_file_left_by_a_pre_m3r_release_does_not_block_acquisition() {
    let dir = tmpdir("legacylock");
    let path = dir.join("accounting.vpac");
    std::fs::write(dir.join("accounting.vpac.lock"), b"424242").unwrap();

    assert!(
        store::StoreLock::acquire(&path).is_ok(),
        "a stale sentinel must be inert"
    );
}

#[test]
fn no_credential_ever_reaches_the_persisted_ledger() {
    let (f, path, _) = store_fixture("secrets");
    f.pool.save_accounting(&path).unwrap();
    let bytes = std::fs::read(&path).unwrap();
    for worker in ["rig-a", "rig-b"] {
        let secret = token(worker);
        assert!(
            !bytes.windows(32).any(|w| w == secret),
            "a worker token reached the ledger"
        );
    }
    assert!(!bytes.windows(32).any(|w| w == TOKEN_KEY));
    // Worker *names* are there, by design: they are the accounting key.
    assert!(
        bytes.windows(5).any(|w| w == b"rig-a"),
        "worker names are the accounting key"
    );
}

#[test]
fn a_restart_keeps_the_totals_and_forgets_sessions_and_jobs() {
    let (mut f, path, now) = store_fixture("restart");
    let a = f.connect("rig-a", now);
    let (job, _, _) = f.submit_share_only(a, now);
    f.pool.save_accounting(&path).unwrap();
    let before = f.pool.accounting().clone();
    let before_commitment = f.pool.accounting_commitment();
    drop(f);

    // A second pool over the same genesis: the ledger is portable because it is
    // bound to the chain identity, not to a directory.
    let mut g = fixture("restart2", 1);
    g.pool.load_accounting(&path).unwrap();

    // Totals survive exactly, byte for byte.
    assert!(same_ledger(g.pool.accounting(), &before));
    assert_eq!(g.pool.accounting_commitment(), before_commitment);
    assert_eq!(g.pool.accounting().totals().accepted, 3);

    // Sessions come back disconnected and jobs do not come back at all, so a
    // pre-restart share can never be credited twice.
    assert_eq!(g.pool.sessions().len(), 0);
    assert_eq!(g.pool.jobs().len(), 0);
    let now2 = now + 5;
    let id = g.connect("rig-a", now2);
    let part = g.pool.sessions().get(id).unwrap().partition.unwrap();
    assert_eq!(
        g.pool
            .submit_share(id, job.id, part.index, part.start, now2)
            .unwrap_err(),
        PoolError::UnknownJob { job_id: job.id }
    );
    assert_eq!(g.pool.accounting().totals().accepted, 3);

    // And it keeps accruing on top of the restored totals.
    g.submit_share_only(id, now2);
    assert_eq!(g.pool.accounting().totals().accepted, 4);
    assert_eq!(g.pool.worker_stats("rig-a").unwrap().accepted, 3);
}

// ============================== property ==============================

#[test]
fn identical_pool_state_produces_identical_accounting_encoding() {
    let now = t0() + 600;
    let mut a = Accounting::new(now, 8, 8);
    let mut b = Accounting::new(now, 8, 8);
    for acc in [&mut a, &mut b] {
        acc.credit_share("rig-a", 1, U256::from_u64(100), now);
        acc.record_rejection("rig-b", 1, RejectReason::Stale, now);
        acc.credit_share("rig-b", 2, U256::from_u64(100), now + 1);
    }
    let identity = StoreIdentity {
        network: NET,
        chain_id: MAGIC,
        genesis: [1u8; 32],
    };
    assert_eq!(a, b);
    assert_eq!(store::encode(&identity, &a), store::encode(&identity, &b));
    assert_eq!(
        store::commitment(&identity, &a),
        store::commitment(&identity, &b)
    );
}

#[test]
fn session_ordering_does_not_change_aggregate_accounting() {
    let now = t0() + 600;
    let mut f = fixture("order-a", 1);
    let a1 = f.connect("rig-a", now);
    let b1 = f.connect("rig-b", now);
    f.submit_share_only(a1, now);
    f.submit_share_only(b1, now);

    let mut g = fixture("order-b", 1);
    let b2 = g.connect("rig-b", now);
    let a2 = g.connect("rig-a", now);
    g.submit_share_only(b2, now);
    g.submit_share_only(a2, now);

    // Same chain, same configuration, same submissions in the opposite order:
    // identical ledgers, byte for byte.
    assert_eq!(f.pool.store_identity(), g.pool.store_identity());
    assert_eq!(f.pool.accounting(), g.pool.accounting());
    assert_eq!(
        f.pool.accounting_commitment(),
        g.pool.accounting_commitment()
    );
    assert_eq!(f.pool.snapshot(now).workers, g.pool.snapshot(now).workers);
}

#[test]
fn identical_template_and_nonce_produce_identical_proof_of_work() {
    let mut f = fixture("powdet", 1);
    let now = t0() + 600;
    let id = f.connect("rig-1", now);
    let job = f.job(id, now);
    let view = f.view(&job);
    for nonce in [job.partition.start, job.partition.start + 7, 1 << 40] {
        let a = job.pow_hash(nonce);
        let b = job.pow_hash(nonce);
        assert_eq!(a, b);
        // And a miner computing it independently gets the same digest.
        assert_eq!(a, view.pow_hash(&ctx(), nonce));
        // Which is exactly the frozen function over the canonical header.
        let expected = crate::block_validation::header_pow_hash(
            MAGIC,
            &view.header(nonce).serialize(),
            &cheap(),
        );
        assert_eq!(a, expected);
    }
}

#[test]
fn every_accepted_share_satisfies_its_assigned_target() {
    let mut cfg = pool_config();
    cfg.limits.max_nonces_per_job = 256;
    let mut f = fixture_with("satisfies", 1, cfg);
    let now = t0() + 600;
    let id = f.connect("rig-1", now);
    let job = f.job(id, now);
    let view = f.view(&job);

    let mut accepted = 0u64;
    let mut rejected = 0u64;
    let mut nonce = job.partition.start;
    for _ in 0..40 {
        let digest = view.pow_hash(&ctx(), nonce);
        let meets = crate::pow_compare::hash_meets_target(&digest, job.share_target);
        let is_block = crate::pow_compare::hash_meets_target(&digest, job.network_target);
        if is_block {
            // Skip: a block would move the chain and end the job.
            nonce += 1;
            continue;
        }
        let out = f
            .pool
            .submit_share(id, job.id, job.partition.index, nonce, now);
        match (&out, meets) {
            (Ok(ShareOutcome::Share { work, .. }), true) => {
                assert_eq!(*work, share_work(job.share_target).unwrap());
                accepted += 1;
            }
            (Err(PoolError::ShareBelowTarget { .. }), false) => rejected += 1,
            other => panic!("outcome disagreed with the target: {other:?}"),
        }
        nonce += 1;
    }
    assert!(
        accepted > 0 && rejected > 0,
        "both outcomes must be exercised (accepted {accepted}, rejected {rejected})"
    );
    let w = f.pool.worker_stats("rig-1").unwrap();
    assert_eq!(w.accepted, accepted);
    assert_eq!(w.rejected_as(RejectReason::BelowTarget), rejected);
    // Credited work is exactly accepted × the target's work; rejections added
    // nothing.
    let mut expected = U256::ZERO;
    for _ in 0..accepted {
        expected = crate::chain_work::add_work(expected, share_work(job.share_target).unwrap());
    }
    assert_eq!(w.work, expected);
}

#[test]
fn job_invalidation_follows_the_template_binding_exactly() {
    let mut f = fixture("binding", 2);
    let now = t0() + 600;
    let id = f.connect("rig-1", now);
    let job = f.job(id, now);
    let binding = f.pool.state_binding();
    assert_eq!(job.binding, binding);
    assert!(!job.is_stale(&binding));

    // Nothing changed: the same generation is reused, not rebuilt.
    let gen_at = f.pool.generation();
    assert!(!f.pool.refresh_template(now).unwrap());
    assert_eq!(f.pool.generation(), gen_at);

    // The mempool changes: the binding changes, so the job is stale.
    f.pay(7, 100_000);
    let after = f.pool.state_binding();
    assert_ne!(after.mempool_fingerprint, binding.mempool_fingerprint);
    assert_eq!(after.parent_hash, binding.parent_hash);
    assert!(job.is_stale(&after));
    assert!(f.pool.refresh_template(now).unwrap());
    assert_eq!(f.pool.generation(), gen_at + 1);
}

#[test]
fn share_ppm_is_integer_and_consistent() {
    assert_eq!(share_ppm(U256::ZERO, U256::ZERO), 0);
    assert_eq!(share_ppm(U256::from_u64(1), U256::ZERO), 0);
    assert_eq!(share_ppm(U256::from_u64(1), U256::from_u64(1)), 1_000_000);
    assert_eq!(share_ppm(U256::from_u64(1), U256::from_u64(2)), 500_000);
    assert_eq!(share_ppm(U256::from_u64(1), U256::from_u64(4)), 250_000);
    // Monotone in the numerator.
    let total = U256::from_u64(1_000);
    let mut last = 0u64;
    for n in [1u64, 10, 100, 500, 999, 1000] {
        let p = share_ppm(U256::from_u64(n), total);
        assert!(p >= last, "ppm must not decrease");
        last = p;
    }
    assert_eq!(last, 1_000_000);
    // Enormous values stay defined rather than overflowing.
    assert!(share_ppm(U256::pow2(250), U256::pow2(251)) <= 500_000);
    assert!(share_ppm(U256::pow2(255), U256::MAX) <= 1_000_000);
}

// ============================== transport ==============================

/// A pool server over a fresh fixture. The chain directory is leaked on purpose
/// so it outlives the server threads.
fn serve(tag: &str, coins: u8, config: PoolConfig) -> (super::SharedPool, PoolServer) {
    let f = fixture_with(tag, coins, config);
    let Fixture { pool, dir, .. } = f;
    std::mem::forget(dir);
    let shared = share(pool);
    let server = PoolServer::bind(shared.clone(), "127.0.0.1:0").unwrap();
    (shared, server)
}

fn client(server: &PoolServer) -> PoolClient {
    PoolClient::connect(server.addr(), Duration::from_secs(5)).unwrap()
}

#[test]
fn a_miner_can_handshake_authorize_subscribe_and_mine_over_tcp() {
    let (shared, server) = serve("tcp", 1, pool_config());
    let mut c = client(&server);

    match c.hello("veltris-miner/1").unwrap() {
        Message::HelloAck {
            network, chain_id, ..
        } => {
            assert_eq!(network, NET.to_byte());
            assert_eq!(chain_id, MAGIC);
        }
        other => panic!("expected a HelloAck, got {other:?}"),
    }
    match c.authorize("rig-1", &token("rig-1")).unwrap() {
        Message::AuthorizationResult { authorized, .. } => assert!(authorized),
        other => panic!("expected an AuthorizationResult, got {other:?}"),
    }
    let (sub, job) = c.subscribe().unwrap();
    match sub {
        Message::SubscriptionResult {
            partition,
            partitions,
            nonce_start,
            nonce_end,
            ..
        } => {
            assert_eq!(partition, 0);
            assert_eq!(partitions, 4);
            assert_eq!(nonce_start, 0);
            assert!(nonce_end < u64::MAX);
        }
        other => panic!("expected a SubscriptionResult, got {other:?}"),
    }
    let view = JobView::from_message(&job).expect("a job");
    assert_eq!(view.height, 1);
    assert!(view.share_target >= view.network_target);

    match c.request(&Message::Ping { token: 77 }).unwrap() {
        Message::Pong { token } => assert_eq!(token, 77),
        other => panic!("expected a Pong, got {other:?}"),
    }

    // A plain share, then the same nonce again (a duplicate), then a block.
    let nonce = view.solve_share_only(&ctx(), HASHES).unwrap();
    match c.submit(view.job_id, 0, nonce).unwrap() {
        Message::ShareAccepted { accepted, .. } => assert_eq!(accepted, 1),
        other => panic!("expected a ShareAccepted, got {other:?}"),
    }
    match c.submit(view.job_id, 0, nonce).unwrap() {
        Message::ShareRejected { code, .. } => assert_eq!(code, RejectReason::Duplicate.code()),
        other => panic!("expected a rejection, got {other:?}"),
    }

    let block_nonce = view.solve(&ctx(), view.network_target, HASHES).unwrap();
    c.send(&Message::SubmitShare {
        job_id: view.job_id,
        partition: 0,
        nonce: block_nonce,
    })
    .unwrap();
    assert!(matches!(c.recv().unwrap(), Message::ShareAccepted { .. }));
    match c.recv().unwrap() {
        Message::BlockAccepted { height, .. } => assert_eq!(height, 1),
        other => panic!("expected a BlockAccepted, got {other:?}"),
    }

    {
        let p = super::lock(&shared).unwrap();
        assert_eq!(p.node().chain.economic_tip().height, 1);
        assert_eq!(p.accounting().totals().blocks_found, 1);
        assert_eq!(p.accounting().totals().accepted, 2);
        assert_eq!(p.block_solutions().len(), 1);
    }

    c.send(&Message::Disconnect {
        reason: "done".into(),
    })
    .unwrap();
    server.shutdown();
}

#[test]
fn malformed_oversized_and_foreign_frames_are_refused_without_panicking() {
    let (_shared, server) = serve("tcpbad", 1, pool_config());

    // Random bytes.
    let mut c = client(&server);
    c.send_raw(&[0xFF; 40]).unwrap();
    match c.recv().unwrap() {
        Message::ServerNotice { code, .. } => assert_eq!(code, RejectReason::Malformed.code()),
        other => panic!("expected a notice, got {other:?}"),
    }

    // A well-formed prefix declaring an impossible length.
    let mut c = client(&server);
    let mut frame = encode(&Message::Ping { token: 1 });
    frame[8..12].copy_from_slice(&(protocol::MAX_FRAME_BYTES as u32 + 1).to_le_bytes());
    c.send_raw(&frame).unwrap();
    match c.recv().unwrap() {
        Message::ServerNotice { code, .. } => assert_eq!(code, RejectReason::ResourceLimit.code()),
        other => panic!("expected a notice, got {other:?}"),
    }

    // An unsupported protocol version.
    let mut c = client(&server);
    let mut frame = encode(&Message::Ping { token: 1 });
    frame[4..6].copy_from_slice(&7u16.to_le_bytes());
    c.send_raw(&frame).unwrap();
    match c.recv().unwrap() {
        Message::ServerNotice { code, .. } => {
            assert_eq!(code, RejectReason::ProtocolMismatch.code())
        }
        other => panic!("expected a notice, got {other:?}"),
    }

    // A server-only message coming from a client.
    let mut c = client(&server);
    c.send(&Message::Pong { token: 1 }).unwrap();
    match c.recv().unwrap() {
        Message::ServerNotice { code, .. } => assert_eq!(code, RejectReason::Malformed.code()),
        other => panic!("expected a notice, got {other:?}"),
    }

    // The server is still healthy after all of that.
    let mut good = client(&server);
    assert!(matches!(good.hello("m").unwrap(), Message::HelloAck { .. }));
    server.shutdown();
}

#[test]
fn unauthenticated_and_badly_authenticated_clients_get_nothing() {
    let (_shared, server) = serve("tcpauth", 1, pool_config());

    let mut c = client(&server);
    c.hello("m").unwrap();
    // Subscribe without authorizing.
    match c.request(&Message::Subscribe).unwrap() {
        Message::ServerNotice { code, .. } => assert_eq!(code, RejectReason::Unauthorized.code()),
        other => panic!("expected a notice, got {other:?}"),
    }
    // Submit without authorizing.
    match c
        .request(&Message::SubmitShare {
            job_id: 1,
            partition: 0,
            nonce: 0,
        })
        .unwrap()
    {
        Message::ShareRejected { code, .. } => assert_eq!(code, RejectReason::Unauthorized.code()),
        other => panic!("expected a rejection, got {other:?}"),
    }
    // A wrong credential.
    match c.authorize("rig-1", &[0u8; 32]).unwrap() {
        Message::AuthorizationResult {
            authorized, code, ..
        } => {
            assert!(!authorized);
            assert_eq!(code, RejectReason::AuthFailed.code());
        }
        other => panic!("expected an AuthorizationResult, got {other:?}"),
    }
    server.shutdown();
}

#[test]
fn the_session_cap_refuses_extra_connections() {
    let mut cfg = pool_config();
    cfg.limits.max_sessions = 2;
    cfg.limits.max_sessions_per_addr = 2;
    let (_shared, server) = serve("tcpcap", 1, cfg);

    let mut held = Vec::new();
    for _ in 0..2 {
        let mut c = client(&server);
        assert!(matches!(c.hello("m").unwrap(), Message::HelloAck { .. }));
        held.push(c);
    }
    let mut over = client(&server);
    match over.recv() {
        Ok(Message::ServerNotice { code, .. }) => {
            assert_eq!(code, RejectReason::ResourceLimit.code());
        }
        Ok(other) => panic!("expected a refusal, got {other:?}"),
        // A closed connection is an equally honest refusal.
        Err(_) => {}
    }
    assert!(server.refused_connections() + server.accepted_connections() >= 3);
    server.shutdown();
}

#[test]
fn shutdown_completes_with_a_blocked_client() {
    let (_shared, server) = serve("tcpshut", 1, pool_config());
    let mut c = client(&server);
    c.hello("m").unwrap();
    // The client now sits waiting for a frame that will never come; the server
    // must still shut down promptly rather than waiting out any timeout.
    let started = std::time::Instant::now();
    server.shutdown();
    assert!(
        started.elapsed() < Duration::from_secs(10),
        "shutdown took {:?}",
        started.elapsed()
    );
    // The client observes the close (either a notice or an EOF).
    let _ = c.recv();
}

#[test]
fn an_idle_client_is_disconnected_at_the_handshake_deadline() {
    let mut cfg = pool_config();
    cfg.limits.handshake_timeout = Duration::from_secs(1);
    cfg.limits.poll_interval = Duration::from_millis(50);
    let (shared, server) = serve("tcpidle", 1, cfg);

    let mut c = client(&server);
    c.deadline = Duration::from_secs(6);
    // Connect and say nothing at all.
    std::thread::sleep(Duration::from_millis(2500));
    {
        let p = super::lock(&shared).unwrap();
        assert_eq!(p.sessions().len(), 0, "the deadline must close the session");
    }
    let _ = c.recv();
    server.shutdown();
}

#[test]
fn a_server_restart_does_not_resurrect_jobs_or_sessions() {
    let (shared, server) = serve("tcprestart", 1, pool_config());
    let mut c = client(&server);
    c.hello("m").unwrap();
    c.authorize("rig-1", &token("rig-1")).unwrap();
    let (_, job) = c.subscribe().unwrap();
    let view = JobView::from_message(&job).unwrap();
    let nonce = view.solve_share_only(&ctx(), HASHES).unwrap();
    assert!(matches!(
        c.submit(view.job_id, 0, nonce).unwrap(),
        Message::ShareAccepted { .. }
    ));
    c.close();
    server.shutdown();

    // A new server over the same pool: no session survived, and the old job id
    // is unknown, so the same nonce cannot be credited a second time.
    let server = PoolServer::bind(shared.clone(), "127.0.0.1:0").unwrap();
    {
        let p = super::lock(&shared).unwrap();
        assert_eq!(p.sessions().len(), 0);
    }
    let mut c = client(&server);
    c.hello("m").unwrap();
    c.authorize("rig-1", &token("rig-1")).unwrap();
    let (_, job2) = c.subscribe().unwrap();
    let view2 = JobView::from_message(&job2).unwrap();
    assert_ne!(view2.job_id, view.job_id);
    match c.submit(view.job_id, 0, nonce).unwrap() {
        Message::ShareRejected { code, .. } => {
            assert!(
                code == RejectReason::UnknownJob.code() || code == RejectReason::ExpiredJob.code()
            );
        }
        other => panic!("expected a rejection, got {other:?}"),
    }
    {
        let p = super::lock(&shared).unwrap();
        assert_eq!(p.accounting().totals().accepted, 1);
    }
    server.shutdown();
}

// ============================== integration ==============================

#[test]
fn a_pool_mined_block_matches_direct_phase_114_assembly() {
    let mut f = fixture("assembly", 2);
    let now = t0() + 600;
    f.pay(7, 150_000);
    let id = f.connect("rig-1", now);

    // What the pool will hand out.
    let job = f.job(id, now);
    // What a node building the same candidate directly would produce.
    let direct = direct_builder()
        .build(&f.pool.node().chain, &f.pool.node().mempool, now)
        .unwrap();

    let view = f.view(&job);
    let nonce = view.solve(&ctx(), view.network_target, HASHES).unwrap();
    let expected = direct.assemble(nonce).expect("the same nonce wins");

    let out = f
        .pool
        .submit_share(id, job.id, job.partition.index, nonce, now)
        .unwrap();
    let hash = match out {
        ShareOutcome::Block { hash, .. } => hash,
        other => panic!("expected a block, got {other:?}"),
    };
    assert_eq!(hash, expected.hash);
    let stored = f.pool.node().chain.body_by_hash(&hash).unwrap();
    assert_eq!(stored.serialize(), expected.body.serialize());
    assert_eq!(
        f.pool.node().chain.header_by_hash(&hash).unwrap(),
        expected.header
    );
}

#[test]
fn the_explorer_indexes_a_pool_mined_block_with_no_special_handling() {
    use crate::econ_explorer::rebuild::{
        cumulative_work, rebuild_from_chain, verify_against_chain,
    };
    use crate::econ_explorer::{Explorer, ExplorerConfig};

    let mut f = fixture("explorer", 2);
    let now = t0() + 600;
    f.pay(7, 200_000);
    let id = f.connect("rig-1", now);
    let (_, _, out) = f.submit_block(id, now);
    let hash = match out {
        ShareOutcome::Block { hash, .. } => hash,
        other => panic!("expected a block, got {other:?}"),
    };

    let mut e = Explorer::new(ExplorerConfig {
        pow_limit: POW_LIMIT,
        network: NET,
    });
    rebuild_from_chain(&mut e, &f.pool.node().chain, &f.genesis_utxos()).unwrap();
    verify_against_chain(&e, &f.pool.node().chain).unwrap();
    assert_eq!(e.tip_height(), 1);
    assert_eq!(e.tip_hash(), hash);
    // The pool's payout is an ordinary address to the explorer.
    let payout = e
        .address(&addr_of(POOL_KEY).pkh())
        .expect("the payout address");
    assert_eq!(
        payout.total_received,
        block_subsidy(1) + e.block_at(1).unwrap().fees
    );
    assert_eq!(
        cumulative_work(&f.pool.node().chain, 1),
        e.block_at(1).unwrap().work
    );
    assert_eq!(e.transactions().in_block(&hash).len(), 2);
}

#[test]
fn a_pool_block_updates_the_wallet_through_the_normal_connect_path() {
    let mut f = fixture("wallet", 2);
    let now = t0() + 600;
    let txid = f.pay(7, 300_000);
    let id = f.connect("rig-1", now);
    let (_, _, out) = f.submit_block(id, now);
    let hash = match out {
        ShareOutcome::Block { hash, .. } => hash,
        other => panic!("expected a block, got {other:?}"),
    };

    // The wallet is entirely outside the pool; it learns about the block the way
    // it always does.
    let body = f.pool.node().chain.body_by_hash(&hash).unwrap();
    f.wallet.connect_block(1, hash, &body);
    f.wallet.sync_mempool(&f.pool.node().mempool);
    f.wallet.verify_against_chain(&f.pool.node().chain).unwrap();
    let record = f
        .wallet
        .history()
        .get(&txid)
        .expect("the payment is known to the wallet");
    assert!(matches!(
        record.status,
        crate::econ_wallet::TxStatus::Confirmed { height: 1, .. }
    ));
    // The pool holds no wallet and no key of its own.
    assert_eq!(f.pool.payout_address().network(), NET);
}

// ============================== regression ==============================

#[test]
fn the_pool_layer_changes_no_frozen_constant() {
    // The pool's magic is its own, and collides with no other family.
    assert_eq!(POOL_MAGIC, *b"VPP1");
    assert_ne!(POOL_MAGIC, *b"VFP1");
    assert_ne!(POOL_MAGIC, *b"VBP1");
    assert_eq!(POOL_PROTOCOL_VERSION, 1);
    assert_eq!(store::STORE_MAGIC, *b"VPAC");
    assert_eq!(store::STORE_VERSION, 1);

    // Consensus constants are what they were.
    assert_eq!(crate::header::HEADER_LEN, 92);
    assert_eq!(crate::block_body::MAX_BLOCK_BODY_BYTES, 1_000_000);
    assert_eq!(crate::econ_block::COINBASE_MATURITY, 100);
    assert_eq!(crate::MAX_SUPPLY_STARDUST, 4_000_000_000_000_000);

    // The reject-code table is stable, and its indices are the persisted ones.
    assert_eq!(REJECT_REASON_COUNT, 20);
    for (i, r) in RejectReason::ALL.iter().enumerate() {
        assert_eq!(r.index(), i);
        assert_eq!(r.code(), (i + 1) as u16);
        assert_eq!(RejectReason::from_code(r.code()), Some(*r));
        assert!(!r.phrase().is_empty());
    }
    assert_eq!(RejectReason::from_code(0), None);
    assert_eq!(RejectReason::from_code(9999), None);
}

#[test]
fn rejected_work_never_reaches_the_chain_the_mempool_or_the_accounting() {
    let mut f = fixture("noeffect", 2);
    let now = t0() + 600;
    f.pay(7, 100_000);
    let id = f.connect("rig-1", now);
    let job = f.job(id, now);

    let tip = f.pool.node().chain.economic_tip();
    let mempool_txs = f.pool.node().mempool.len();
    let utxos = f.pool.node().chain.utxo_set().len();
    let work = f.pool.accounting().totals().work;

    // Every refusal class, one after another.
    let _ = f
        .pool
        .submit_share(id, 4242, job.partition.index, job.partition.start, now);
    let _ = f
        .pool
        .submit_share(id, job.id, job.partition.index, job.partition.end + 1, now);
    let _ = f.pool.submit_share(id, job.id, 3, job.partition.start, now);
    let _ = f.pool.submit_share(
        id,
        job.id,
        job.partition.index,
        job.partition.start,
        now + 61,
    );

    assert_eq!(f.pool.node().chain.economic_tip(), tip);
    assert_eq!(f.pool.node().mempool.len(), mempool_txs);
    assert_eq!(f.pool.node().chain.utxo_set().len(), utxos);
    assert_eq!(f.pool.accounting().totals().work, work);
    assert_eq!(f.pool.accounting().totals().accepted, 0);
    assert_eq!(f.pool.accounting().totals().blocks_found, 0);
    assert!(f.pool.accounting().totals().rejected >= 4);
}

#[test]
fn the_dispatcher_never_leaks_internal_detail_to_a_client() {
    let f = fixture("leak", 1);
    let now = t0() + 600;
    let shared = share(f.pool);
    let id = {
        let mut p = super::lock(&shared).unwrap();
        p.open_session("127.0.0.1", now).unwrap()
    };

    // A failing call at every stage; the answers carry only stable phrases.
    let messages = vec![
        Message::AuthorizeWorker {
            worker: "rig 1".into(),
            credential: Credential::new(&[1u8; 32]).unwrap(),
        },
        Message::Subscribe,
        Message::SubmitShare {
            job_id: 12345,
            partition: 9,
            nonce: 1,
        },
    ];
    let phrases: Vec<&'static str> = RejectReason::ALL.iter().map(|r| r.phrase()).collect();
    for m in messages {
        let handled = handle_message(&shared, id, &m, now);
        for r in &handled.responses {
            let text = match r {
                Message::AuthorizationResult { message, .. }
                | Message::ShareRejected { message, .. }
                | Message::ServerNotice { message, .. }
                | Message::BlockRejected { message, .. } => message.clone(),
                _ => continue,
            };
            assert!(
                phrases.contains(&text.as_str()) || text == "authorized",
                "unexpected client-visible text: {text}"
            );
            assert!(
                !text.contains('\\') && !text.contains('/'),
                "looks like a path"
            );
            assert!(!text.contains("PoolError"), "an internal Debug leaked");
        }
    }
    // The fixture's chain directory outlives the shared pool.
    drop(shared);
}
