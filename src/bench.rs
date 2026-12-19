//! bench: repeatable performance benchmarks + a counting allocator (Phase 53).
//!
//! Measures release-build timing (min/median/mean/p95/p99/max) and heap
//! allocation (bytes + count, current + peak) for the hot Veltris workloads:
//! block/tx validation, mempool, sync, RPC, explorer, wallet, VeltrisHash,
//! Merkle, JSON, and disk. It exercises only existing code — no consensus,
//! hash, serialization, or protocol behaviour changes.
//!
//!   bench [--iterations <n>] [--out <dir>] [--filter <substr>]
//!
//! On Windows this stands in for perf/flamegraph: workloads are timed directly
//! and ranked by CPU time; heap use comes from the global counting allocator.

use std::alloc::{GlobalAlloc, Layout, System};
use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use serde_json::{Value, json};

use veltris::chain::{Chain, StorageFormat};
use veltris::mempool::Mempool;
use veltris::miner::{DEFAULT_MAX_BLOCK_TXS, build_block_template, mine_next_block};
use veltris::network::Network;
use veltris::p2p::PeerBook;
use veltris::types::{Block, Tx, merkle_root_of};
use veltris::veltrishash::{VeltrisHashParams, veltris_hash};
use veltris::wallet::Wallet;

// ---------------- counting global allocator ----------------

struct Counting;
static CURRENT: AtomicU64 = AtomicU64::new(0);
static PEAK: AtomicU64 = AtomicU64::new(0);
static ALLOCS: AtomicU64 = AtomicU64::new(0);
static BYTES: AtomicU64 = AtomicU64::new(0);

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let p = unsafe { System.alloc(layout) };
        if !p.is_null() {
            let n = layout.size() as u64;
            ALLOCS.fetch_add(1, Ordering::Relaxed);
            BYTES.fetch_add(n, Ordering::Relaxed);
            let cur = CURRENT.fetch_add(n, Ordering::Relaxed) + n;
            PEAK.fetch_max(cur, Ordering::Relaxed);
        }
        p
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) };
        CURRENT.fetch_sub(layout.size() as u64, Ordering::Relaxed);
    }
}

#[global_allocator]
static GLOBAL: Counting = Counting;

#[derive(Clone, Copy)]
struct AllocSnap {
    allocs: u64,
    bytes: u64,
}
fn alloc_snap() -> AllocSnap {
    AllocSnap {
        allocs: ALLOCS.load(Ordering::Relaxed),
        bytes: BYTES.load(Ordering::Relaxed),
    }
}

// ---------------- timing ----------------

struct Stats {
    name: String,
    iters: u64,
    min_ns: u64,
    median_ns: u64,
    mean_ns: u64,
    p95_ns: u64,
    p99_ns: u64,
    max_ns: u64,
    allocs_per_iter: u64,
    bytes_per_iter: u64,
}

fn pct(sorted: &[u64], p: f64) -> u64 {
    if sorted.is_empty() {
        return 0;
    }
    let idx = ((sorted.len() as f64 - 1.0) * p).round() as usize;
    sorted[idx.min(sorted.len() - 1)]
}

/// Time `body` `iters` times (after `warmup` runs), returning stats + the per-
/// iteration heap-allocation delta.
fn bench<F: FnMut()>(name: &str, iters: u64, warmup: u64, mut body: F) -> Stats {
    for _ in 0..warmup {
        body();
    }
    let before = alloc_snap();
    let mut samples = Vec::with_capacity(iters as usize);
    for _ in 0..iters {
        let t = Instant::now();
        body();
        samples.push(t.elapsed().as_nanos() as u64);
    }
    let after = alloc_snap();
    samples.sort_unstable();
    let sum: u128 = samples.iter().map(|&x| x as u128).sum();
    Stats {
        name: name.to_string(),
        iters,
        min_ns: samples[0],
        median_ns: pct(&samples, 0.50),
        mean_ns: (sum / iters as u128) as u64,
        p95_ns: pct(&samples, 0.95),
        p99_ns: pct(&samples, 0.99),
        max_ns: *samples.last().unwrap(),
        allocs_per_iter: (after.allocs - before.allocs) / iters,
        bytes_per_iter: (after.bytes - before.bytes) / iters,
    }
}

impl Stats {
    fn to_json(&self) -> Value {
        json!({
            "workload": self.name,
            "iters": self.iters,
            "min_us": self.min_ns as f64 / 1000.0,
            "median_us": self.median_ns as f64 / 1000.0,
            "mean_us": self.mean_ns as f64 / 1000.0,
            "p95_us": self.p95_ns as f64 / 1000.0,
            "p99_us": self.p99_ns as f64 / 1000.0,
            "max_us": self.max_ns as f64 / 1000.0,
            "allocs_per_iter": self.allocs_per_iter,
            "bytes_per_iter": self.bytes_per_iter,
        })
    }
    fn row(&self) -> String {
        format!(
            "{:<28} {:>10.2} {:>10.2} {:>10.2} {:>10.2} {:>9} {:>11}",
            self.name,
            self.median_ns as f64 / 1000.0,
            self.mean_ns as f64 / 1000.0,
            self.p95_ns as f64 / 1000.0,
            self.max_ns as f64 / 1000.0,
            self.allocs_per_iter,
            self.bytes_per_iter,
        )
    }
}

// ---------------- fixtures ----------------

static DIRN: AtomicU64 = AtomicU64::new(0);
fn temp_dir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!(
        "vltr_bench_{tag}_{}_{}",
        std::process::id(),
        DIRN.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&d);
    d
}

fn signed_tx(from: &Wallet, to: &str, amount: u64, fee: u64, nonce: u64) -> Tx {
    let mut tx = Tx::new_unsigned(from.address(), to.to_string(), amount, fee, nonce);
    tx.sign(from);
    tx
}

/// A testnet chain funded so `miner` holds a large balance, plus a valid
/// candidate block of `tx_count` txs and a chain index holding `accounts`
/// distinct account balances (to expose per-validation clone cost).
struct Fixture {
    chain: Chain,
    miner: Wallet,
    _dir: PathBuf,
}

fn build_fixture(tag: &str, fund_blocks: u64, extra_accounts: u64) -> Fixture {
    let dir = temp_dir(tag);
    let mut chain = Chain::load_on_network(&dir, Network::Testnet).unwrap();
    let miner = Wallet::generate();
    let mut pool = Mempool::new();
    for _ in 0..fund_blocks {
        mine_next_block(
            &mut chain,
            &mut pool,
            &miner.address(),
            DEFAULT_MAX_BLOCK_TXS,
        )
        .unwrap();
    }
    // Populate the index with many distinct accounts via 1000-tx blocks.
    let mut made = 0u64;
    let mut nonce = chain.account_nonce(&miner.address());
    while made < extra_accounts {
        let mut p = Mempool::new();
        let batch = (extra_accounts - made).min(1000);
        for _ in 0..batch {
            let to = Wallet::generate().address();
            let tx = signed_tx(&miner, &to, 1, 0, nonce);
            if p.add_tx(tx, &chain).is_ok() {
                nonce += 1;
                made += 1;
            }
        }
        mine_next_block(&mut chain, &mut p, &miner.address(), DEFAULT_MAX_BLOCK_TXS).unwrap();
    }
    Fixture {
        chain,
        miner,
        _dir: dir,
    }
}

/// A valid candidate next block carrying `tx_count` signed txs from `miner`.
fn candidate_block(chain: &Chain, miner: &Wallet, tx_count: usize) -> Block {
    let mut pool = Mempool::new();
    let mut nonce = chain.account_nonce(&miner.address());
    for _ in 0..tx_count {
        let to = Wallet::generate().address();
        let tx = signed_tx(miner, &to, 1, 0, nonce);
        if pool.add_tx(tx, chain).is_ok() {
            nonce += 1;
        }
    }
    let tmpl = build_block_template(chain, &pool, &miner.address(), DEFAULT_MAX_BLOCK_TXS);
    Block::mine_with_pow(
        tmpl.height,
        tmpl.previous_hash,
        tmpl.txs,
        tmpl.difficulty,
        chain.network().pow_algorithm(),
    )
}

// ---------------- workloads ----------------

fn run_all(iters: u64, filter: &str) -> Vec<Stats> {
    let mut out = Vec::new();
    let mut add = |s: Stats| {
        if s.name.contains(filter) {
            println!("  {}", s.row());
        }
        out.push(s);
    };

    // Wallet signing + single-tx verification.
    {
        let w = Wallet::generate();
        let to = Wallet::generate().address();
        add(bench("wallet_sign", iters.max(2000), 100, || {
            let mut tx = Tx::new_unsigned(w.address(), to.clone(), 100, 1, 0);
            tx.sign(&w);
            std::hint::black_box(&tx);
        }));
        let tx = signed_tx(&w, &to, 100, 1, 0);
        add(bench("tx_verify", iters.max(2000), 100, || {
            std::hint::black_box(tx.verify().is_ok());
        }));
    }

    // Block validation for 100- and 1000-tx blocks (intrinsic: PoW hash + merkle + sigs).
    for &n in &[100usize, 1000] {
        let f = build_fixture(&format!("bv{n}"), (n as u64 / 100).max(2) + 1, 0);
        let block = candidate_block(&f.chain, &f.miner, n);
        let algo = f.chain.network().pow_algorithm();
        add(bench(
            &format!("block_validate_intrinsic_{n}tx"),
            iters.max(50),
            3,
            || {
                std::hint::black_box(block.validate_with_pow(algo).is_ok());
            },
        ));
    }

    // Contextual validation (validate_next_block) against a LARGE account index —
    // this is where the balances/nonces handling dominates.
    {
        let f = build_fixture("ctx", 4, 3000); // ~3000 accounts in the index
        let block = candidate_block(&f.chain, &f.miner, 100);
        add(bench(
            "validate_next_block_100tx_3k_accounts",
            iters.max(200),
            5,
            || {
                std::hint::black_box(f.chain.validate_next_block(&block).is_ok());
            },
        ));
    }

    // Mempool insertion of 10,000 txs.
    {
        add(bench("mempool_insert_10k", iters.max(3), 1, || {
            let dir = temp_dir("mp");
            let mut chain = Chain::load_on_network(&dir, Network::Testnet).unwrap();
            let sender = Wallet::generate();
            let mut p = Mempool::new();
            for _ in 0..12 {
                mine_next_block(&mut chain, &mut p, &sender.address(), DEFAULT_MAX_BLOCK_TXS)
                    .unwrap();
            }
            let to = Wallet::generate().address();
            let mut pool = Mempool::new();
            for n in 0..10_000u64 {
                let tx = signed_tx(&sender, &to, 1, 0, n);
                let _ = pool.add_tx(tx, &chain);
            }
            std::hint::black_box(pool.pending_count());
            let _ = std::fs::remove_dir_all(&dir);
        }));
    }

    // Mining-template generation from a full (1000-tx) mempool.
    {
        let dir = temp_dir("tmpl");
        let mut chain = Chain::load_on_network(&dir, Network::Testnet).unwrap();
        let sender = Wallet::generate();
        let mut p = Mempool::new();
        for _ in 0..12 {
            mine_next_block(&mut chain, &mut p, &sender.address(), DEFAULT_MAX_BLOCK_TXS).unwrap();
        }
        let mut pool = Mempool::new();
        for n in 0..1000u64 {
            let _ = pool.add_tx(
                signed_tx(&sender, &Wallet::generate().address(), 1, 0, n),
                &chain,
            );
        }
        add(bench("mining_template_1000tx", iters.max(200), 5, || {
            std::hint::black_box(
                build_block_template(&chain, &pool, &sender.address(), DEFAULT_MAX_BLOCK_TXS)
                    .txs
                    .len(),
            );
        }));
        let _ = std::fs::remove_dir_all(&dir);
    }

    // Merkle root over 1000 tx ids.
    {
        let ids: Vec<String> = (0..1000).map(|i| format!("{i:064x}")).collect();
        add(bench("merkle_root_1000", iters.max(500), 10, || {
            std::hint::black_box(merkle_root_of(&ids));
        }));
    }

    // JSON parse + serialize of a 1000-tx block.
    {
        let f = build_fixture("json", 3, 0);
        let block = candidate_block(&f.chain, &f.miner, 1000);
        let bytes = serde_json::to_vec(&block).unwrap();
        add(bench("json_parse_block_1000tx", iters.max(200), 5, || {
            std::hint::black_box(serde_json::from_slice::<Block>(&bytes).unwrap().hash);
        }));
        add(bench(
            "json_serialize_block_1000tx",
            iters.max(200),
            5,
            || {
                std::hint::black_box(serde_json::to_vec(&block).unwrap().len());
            },
        ));
    }

    // VeltrisHash: devnet (8 KiB/16) and a min-conforming (8 MiB) sample.
    {
        use veltris::veltrishash::{MIN_SCRATCHPAD_BYTES, VeltrisHashInput};
        let input = VeltrisHashInput {
            network_magic: 0x564c5444,
            height: 1,
            prev_hash: [7u8; 32],
            merkle_root: [9u8; 32],
            timestamp: 1_700_000_000,
            nonce: 42,
        };
        let devnet = VeltrisHashParams::new(8 * 1024, 16);
        add(bench(
            "veltrishash_devnet_8kib",
            iters.max(2000),
            50,
            || {
                std::hint::black_box(veltris_hash(&input, &devnet));
            },
        ));
        let minp = VeltrisHashParams::new(MIN_SCRATCHPAD_BYTES, 64);
        add(bench("veltrishash_8mib_64iter", iters.max(20), 2, || {
            std::hint::black_box(veltris_hash(&input, &minp));
        }));
    }

    // Index lookup (balance) on a large index.
    {
        let f = build_fixture("idx", 4, 3000);
        let addr = f.miner.address();
        add(bench(
            "index_balance_lookup",
            iters.max(50000),
            1000,
            || {
                std::hint::black_box(f.chain.balance(&addr));
            },
        ));
    }

    // Block sync: apply 100 validated blocks onto a fresh chain.
    {
        let src = build_fixture("srcsync", 100, 0); // 100-block chain
        let blocks = src.chain.blocks_from(1, 1000);
        add(bench("block_sync_100", iters.max(20), 2, || {
            let dir = temp_dir("dstsync");
            let mut dst = Chain::load_on_network(&dir, Network::Testnet).unwrap();
            dst.apply_blocks(blocks.clone()).unwrap();
            std::hint::black_box(dst.height());
            let _ = std::fs::remove_dir_all(&dir);
        }));
        // Header materialization for the same 100-block chain.
        add(bench("header_sync_100", iters.max(500), 10, || {
            std::hint::black_box(src.chain.headers_from(1, 1000).len());
        }));
    }

    // Disk: full chain load time by height (exposes the O(n) full-rewrite/load
    // model — startup cost grows linearly with chain length).
    for &h in &[25u64, 100, 300] {
        let f = build_fixture(&format!("disk{h}"), h, 0);
        add(bench(
            &format!("chain_load_{h}_blocks"),
            iters.max(20),
            2,
            || {
                std::hint::black_box(
                    Chain::load_on_network(&f._dir, Network::Testnet)
                        .unwrap()
                        .height(),
                );
            },
        ));
    }

    // RPC routing + explorer render throughput.
    {
        let dir = temp_dir("rpc");
        let mut c = Chain::load_on_network(&dir, Network::Testnet).unwrap();
        let wallet = Wallet::generate();
        let mut p = Mempool::new();
        for _ in 0..3 {
            mine_next_block(&mut c, &mut p, &wallet.address(), DEFAULT_MAX_BLOCK_TXS).unwrap();
        }
        let chain = Mutex::new(c);
        let pool = Mutex::new(Mempool::new());
        let book = Mutex::new(PeerBook::load(&dir).unwrap());
        let addr = wallet.address();
        add(bench("rpc_health", iters.max(5000), 100, || {
            std::hint::black_box(
                veltris::rpc::route("GET", "/health", "", &chain, &pool, &book, &wallet).0,
            );
        }));
        add(bench("rpc_balance", iters.max(5000), 100, || {
            std::hint::black_box(
                veltris::rpc::route(
                    "GET",
                    &format!("/balance/{addr}"),
                    "",
                    &chain,
                    &pool,
                    &book,
                    &wallet,
                )
                .0,
            );
        }));
        add(bench("explorer_home", iters.max(2000), 50, || {
            std::hint::black_box(
                veltris::explorer::render("GET", "/", "", &chain, &pool, &book, &wallet).0,
            );
        }));
        let _ = std::fs::remove_dir_all(&dir);
    }

    out
}

/// Storage v1 vs v2 comparison (Phase 56). Append latency at height `h` (v1
/// rewrites the whole chain per block; v2 appends one record) and startup time
/// (v1 re-validates every block; v2 reconstructs from the append-only log).
fn storage_perf(heights: &[usize]) -> Vec<Stats> {
    let mut out = Vec::new();
    let mut add = |s: Stats| {
        println!("  {}", s.row());
        out.push(s);
    };
    for &(name, fmt) in &[("v1", StorageFormat::V1), ("v2", StorageFormat::V2)] {
        for &h in heights {
            // Append latency at ~h blocks.
            {
                let dir = temp_dir(&format!("{name}app{h}"));
                let mut chain =
                    Chain::load_on_network_with_format(&dir, Network::Testnet, fmt).unwrap();
                let miner = Wallet::generate();
                let mut pool = Mempool::new();
                for _ in 0..h {
                    mine_next_block(
                        &mut chain,
                        &mut pool,
                        &miner.address(),
                        DEFAULT_MAX_BLOCK_TXS,
                    )
                    .unwrap();
                }
                add(bench(&format!("{name}_append_at_{h}"), 20, 2, || {
                    mine_next_block(
                        &mut chain,
                        &mut pool,
                        &miner.address(),
                        DEFAULT_MAX_BLOCK_TXS,
                    )
                    .unwrap();
                }));
                drop(chain);
                let _ = std::fs::remove_dir_all(&dir);
            }
            // Startup time at h blocks.
            {
                let dir = temp_dir(&format!("{name}start{h}"));
                {
                    let mut chain =
                        Chain::load_on_network_with_format(&dir, Network::Testnet, fmt).unwrap();
                    let miner = Wallet::generate();
                    let mut pool = Mempool::new();
                    for _ in 0..h {
                        mine_next_block(
                            &mut chain,
                            &mut pool,
                            &miner.address(),
                            DEFAULT_MAX_BLOCK_TXS,
                        )
                        .unwrap();
                    }
                }
                add(bench(&format!("{name}_startup_{h}_blocks"), 12, 2, || {
                    let c =
                        Chain::load_on_network_with_format(&dir, Network::Testnet, fmt).unwrap();
                    std::hint::black_box(c.height());
                }));
                let _ = std::fs::remove_dir_all(&dir);
            }
        }
    }
    out
}

// ---------------- main ----------------

fn main() {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let mut iters = 0u64; // 0 => use each workload's sensible default
    let mut out_dir = PathBuf::from("bench");
    let mut filter = String::new();
    let mut storage_only = false;
    let mut it = argv.iter();
    while let Some(flag) = it.next() {
        match flag.as_str() {
            "--iterations" => iters = it.next().and_then(|v| v.parse().ok()).unwrap_or(0),
            "--out" => out_dir = PathBuf::from(it.next().cloned().unwrap_or_default()),
            "--filter" => filter = it.next().cloned().unwrap_or_default(),
            "--storage-only" => storage_only = true,
            other => {
                eprintln!("unknown flag {other}");
                std::process::exit(1);
            }
        }
    }

    println!("Veltris bench (release). Times in microseconds (us).");
    println!(
        "  {:<28} {:>10} {:>10} {:>10} {:>10} {:>9} {:>11}",
        "workload", "median", "mean", "p95", "max", "allocs", "bytes/it"
    );
    let stats = if storage_only {
        storage_perf(&[100, 300])
    } else {
        run_all(iters, &filter)
    };

    // Rank by mean CPU time (hottest first).
    let mut ranked: Vec<&Stats> = stats.iter().collect();
    ranked.sort_by(|a, b| b.mean_ns.cmp(&a.mean_ns));
    println!("\nHottest workloads by mean CPU time:");
    for (i, s) in ranked.iter().take(8).enumerate() {
        println!(
            "  {}. {:<32} {:.2} us  ({} allocs, {} B/iter)",
            i + 1,
            s.name,
            s.mean_ns as f64 / 1000.0,
            s.allocs_per_iter,
            s.bytes_per_iter
        );
    }

    let report = json!({
        "coin": "Veltris",
        "phase": 53,
        "build": "release",
        "peak_heap_bytes": PEAK.load(Ordering::Relaxed),
        "total_allocs": ALLOCS.load(Ordering::Relaxed),
        "total_alloc_bytes": BYTES.load(Ordering::Relaxed),
        "workloads": stats.iter().map(|s| s.to_json()).collect::<Vec<_>>(),
        "ranked_by_mean_ns": ranked.iter().map(|s| json!({"workload": s.name, "mean_us": s.mean_ns as f64/1000.0})).collect::<Vec<_>>(),
    });
    let _ = std::fs::create_dir_all(&out_dir);
    let path = out_dir.join("report.json");
    std::fs::write(&path, serde_json::to_string_pretty(&report).unwrap()).expect("write report");
    println!(
        "\npeak heap: {} KiB   total allocs: {}",
        PEAK.load(Ordering::Relaxed) / 1024,
        ALLOCS.load(Ordering::Relaxed)
    );
    println!("report: {}", path.display());
}
