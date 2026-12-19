//! Scaling benchmarks for the paths Phase 120 measured as super-linear
//! (Phase 124).
//!
//! # Why these are separate from [`super::bench`]
//!
//! The Phase-122 benchmark set measures a node doing ordinary work at ordinary
//! sizes: a four-transaction mempool, a twenty-block chain. That is the right
//! shape for "did this change cost anything", and it is exactly the wrong shape
//! for finding a quadratic: at n = 4 an O(n²) loop and an O(n log n) one are
//! indistinguishable.
//!
//! These benchmarks sweep the input size instead. A quadratic path shows up as a
//! **cost per item that grows with n**; a linearithmic one shows a cost per item
//! that is roughly flat. That ratio — not the absolute microseconds — is what
//! the sweep is for, and it is what a later change should be judged on.
//!
//! # The fixtures are synthetic, and say so
//!
//! [`template_selection`] and [`block_assembly`] seed a mempool from a
//! constructed UTXO set rather than from a mined chain, because funding a
//! thousand independent transactions from a real chain would measure the
//! funding, not the selection. Every transaction is a real, signed, canonically
//! serialized transaction admitted through [`Mempool::admit`] — the *only*
//! admission path — so what is being measured is the real selection code over a
//! real mempool. What is not real is where the coins came from.
//!
//! [`explorer_rebuild`] uses an actual mined chain, because a rebuild has to
//! read actual bodies.

use std::time::Instant;

use ed25519_dalek::{Signer, SigningKey};

use crate::authorization::{TxSighashCache, pubkey_hash, sighash};
use crate::block_body::{SEQUENCE_FINAL, TX_VERSION, Transaction, TxInput, TxOutput};
use crate::block_template::{BlockTemplateBuilder, TemplateConfig};
use crate::econ_mempool::{Mempool, MempoolConfig};
use crate::econ_node::testnet;
use crate::utxo::{OutPoint, Utxo, UtxoSet};

use super::bench::{BenchConfig, BenchReport, Measurement};
use super::cluster::{Cluster, ClusterConfig};
use super::{OpsError, unique_root};

/// Mempool sizes the sweep uses. Chosen so the largest is big enough for a
/// quadratic to be unmistakable and small enough that the whole sweep is a
/// minute, not an afternoon.
pub const MEMPOOL_SIZES: [usize; 3] = [200, 400, 800];

/// Chain heights the rebuild sweep uses.
pub const REBUILD_HEIGHTS: [u64; 3] = [50, 100, 200];

/// Every scaling benchmark, in one report.
pub fn run_all(config: &BenchConfig) -> Result<BenchReport, OpsError> {
    let mut measurements = Vec::new();
    for (i, n) in MEMPOOL_SIZES.iter().enumerate() {
        measurements.push(template_selection(config, *n, SELECTION_NAMES[i])?);
    }
    measurements.push(redundant_sizing(config, *MEMPOOL_SIZES.last().unwrap())?);
    measurements.extend(mining_lock_hold(config)?);
    measurements.push(block_assembly(config, *MEMPOOL_SIZES.last().unwrap())?);
    for (i, h) in REBUILD_HEIGHTS.iter().enumerate() {
        measurements.push(explorer_rebuild(config, *h, REBUILD_NAMES[i])?);
    }
    Ok(BenchReport {
        measurements,
        blocks: config.blocks,
        iterations: config.iterations,
    })
}

/// `Measurement::name` is `&'static str`, so the sweep's labels are constants
/// rather than formatted strings. Kept beside [`MEMPOOL_SIZES`] so they cannot
/// drift apart silently.
const SELECTION_NAMES: [&str; 3] = [
    "template selection n=200",
    "template selection n=400",
    "template selection n=800",
];

const REBUILD_NAMES: [&str; 3] = [
    "explorer rebuild h=50",
    "explorer rebuild h=100",
    "explorer rebuild h=200",
];

// ---------------------------------------------------------------------------
// Fixtures
// ---------------------------------------------------------------------------

/// A mempool holding `n` independent, signed, admitted transactions.
///
/// Independent on purpose: a chain of parent→child transactions would measure
/// the dependency walk, while the selection loop this phase is about is
/// dominated by the *rescan*. Fees vary by index so the fee-rate ordering has
/// real work to do and is not a single tie broken by txid.
fn seeded_mempool(n: usize) -> Result<(Mempool, SigningKey, UtxoSet), OpsError> {
    let sk = SigningKey::from_bytes(&[7u8; 32]);
    let pkh = pubkey_hash(&sk.verifying_key().to_bytes());

    // One confirmed coin per transaction, at distinct outpoints.
    let mut entries = Vec::with_capacity(n);
    for i in 0..n {
        let mut txid = [0u8; 32];
        txid[..8].copy_from_slice(&(i as u64).to_le_bytes());
        txid[8] = 0xC0;
        entries.push((
            OutPoint::new(txid, 0),
            Utxo {
                amount: 1_000_000,
                output_type: 0,
                pkh,
                height_created: 0,
                is_coinbase: false,
            },
        ));
    }
    let confirmed = UtxoSet::from_entries(entries.iter().cloned());
    let confirmed_copy = confirmed.clone();

    let mut config = MempoolConfig::default();
    // The sweep is about selection cost, so the caps must not truncate it.
    config.max_txs = config.max_txs.max(n * 2);
    let mut mempool = Mempool::new(config, testnet::CHAIN_ID);
    mempool.update_chain(confirmed, 0, &[], &[]);

    for (i, (op, coin)) in entries.iter().enumerate() {
        // A spread of fees, so fee-rate ordering is a real comparison.
        let fee = 1_000 + (i as u64 % 97) * 13;
        let tx = spend(&sk, op.txid, op.index, coin.amount, coin.amount - fee, pkh);
        mempool
            .admit(tx)
            .map_err(|e| OpsError::Bench(format!("admit: {e:?}")))?;
    }
    Ok((mempool, sk, confirmed_copy))
}

/// One signed 1-in-1-out transaction, over the frozen sighash.
fn spend(
    sk: &SigningKey,
    prev_txid: [u8; 32],
    prev_index: u32,
    spent: u64,
    value: u64,
    pkh: [u8; 32],
) -> Transaction {
    let pk = sk.verifying_key().to_bytes();
    let mut tx = Transaction {
        version: TX_VERSION,
        inputs: vec![TxInput {
            prev_txid,
            prev_index,
            pubkey: pk,
            signature: [0u8; 64],
            sequence: SEQUENCE_FINAL,
        }],
        outputs: vec![TxOutput {
            amount: value,
            output_type: 0,
            pkh,
        }],
        locktime: 0,
    };
    let cache = TxSighashCache::new(&tx);
    let sh = sighash(&tx, &cache, 0, spent, 0, &pkh, testnet::CHAIN_ID);
    tx.inputs[0].signature = sk.sign(&sh).to_bytes();
    tx
}

// ---------------------------------------------------------------------------
// P-1: template selection
// ---------------------------------------------------------------------------

/// Time [`Mempool::block_template`] over a mempool of `n` transactions.
///
/// This is the loop Phase 120 recorded as O(n²): an outer loop that rescans
/// every remaining entry to pick the next best.
pub fn template_selection(
    config: &BenchConfig,
    n: usize,
    name: &'static str,
) -> Result<Measurement, OpsError> {
    let (mempool, _sk, _utxos) = seeded_mempool(n)?;
    let mut samples = Vec::with_capacity(config.iterations);
    let mut selected = 0usize;
    for _ in 0..config.iterations {
        let started = Instant::now();
        let template = mempool.block_template();
        samples.push(started.elapsed().as_micros() as u64);
        selected = template.len();
    }
    Ok(Measurement {
        name,
        unit: "one selection pass",
        samples_us: samples,
        note: format!("{n} independent transactions in, {selected} selected"),
    })
}

// ---------------------------------------------------------------------------
// P-2: the work that was removed
// ---------------------------------------------------------------------------

/// Time exactly the per-candidate work Phase 124 removed from the builder.
///
/// For every candidate the builder used to serialize the transaction to learn
/// its length, hash it into a `txid`, and look the mempool entry back up to
/// read its fee — three derivations of numbers the mempool had already recorded
/// at admission. This measures those three, and nothing else.
///
/// It is written as a benchmark rather than as a subtraction between two other
/// benchmarks on purpose: inferring a component by subtracting two independently
/// measured medians attributes the noise of both to the component.
///
/// **After the change this cost is not reduced — it is gone**, so the number
/// below is the whole of what P-2 saved per template, at this mempool size.
pub fn redundant_sizing(config: &BenchConfig, n: usize) -> Result<Measurement, OpsError> {
    let (mempool, _sk, _utxos) = seeded_mempool(n)?;
    let candidates = mempool.template_candidates();
    let mut samples = Vec::with_capacity(config.iterations);
    for _ in 0..config.iterations {
        let started = Instant::now();
        let mut sink = 0usize;
        for c in &candidates {
            sink += c.tx.serialize().len();
            let txid = c.tx.txid();
            sink += mempool.entry(&txid).map(|e| e.fee as usize).unwrap_or(0);
        }
        samples.push(started.elapsed().as_micros() as u64);
        // Keep the loop from being optimized away entirely.
        std::hint::black_box(sink);
    }
    Ok(Measurement {
        name: "redundant sizing n=800",
        unit: "one template's worth",
        samples_us: samples,
        note: format!("{n} × (serialize + txid + entry lookup), the work P-2 deleted"),
    })
}

// ---------------------------------------------------------------------------
// P-2: block assembly
// ---------------------------------------------------------------------------

/// Time [`BlockTemplateBuilder::build`] end to end over a full mempool.
///
/// Selection plus everything the builder does with what selection returned:
/// sizing each transaction, looking up its fee, building the coinbase, and
/// serializing the body. Phase 120 recorded that the sizing step re-serialized
/// every transaction to learn a length the mempool had already recorded.
///
/// **The fixture is honest about what it is.** The chain is a real mined chain;
/// the mempool is the synthetic one, so its transactions spend outputs that
/// chain never had. The builder does not validate inputs — that is
/// `add_body`'s job — so the assembly work measured here is exactly the
/// assembly work of a real template. The block would not be *valid*; it is not
/// submitted anywhere.
pub fn block_assembly(config: &BenchConfig, n: usize) -> Result<Measurement, OpsError> {
    let cluster = Cluster::launch(ClusterConfig::rooted(
        1,
        config.root.join(format!("assembly{n}")),
    ))?;
    let (mut mempool, sk, utxos) = seeded_mempool(n)?;
    let height = cluster.status(0)?.height;
    // The builder requires the mempool to be validating against the chain it is
    // extending; re-anchor the synthetic set at that height.

    mempool.update_chain(utxos, height, &[], &[]);

    let pkh = pubkey_hash(&sk.verifying_key().to_bytes());
    let builder = BlockTemplateBuilder::new(TemplateConfig {
        payout_pkh: pkh,
        payout_output_type: 0,
        ..TemplateConfig::default()
    });
    let now = testnet::GENESIS_TIMESTAMP + 600 * (height + 1);

    let chain = cluster
        .node(0)
        .ok_or(OpsError::NotRunning(0))?
        .chain()
        .clone();
    let mut samples = Vec::with_capacity(config.iterations);
    let mut txs = 0usize;
    {
        let guard = chain.lock().map_err(|_| OpsError::Poisoned)?;
        for _ in 0..config.iterations {
            let started = Instant::now();
            let template = builder
                .build(&guard, &mempool, now)
                .map_err(|e| OpsError::Bench(format!("build: {e:?}")))?;
            samples.push(started.elapsed().as_micros() as u64);
            txs = template.stats.tx_count;
        }
    }
    cluster.shutdown()?;
    Ok(Measurement {
        name: "block assembly n=800",
        unit: "one full template",
        samples_us: samples,
        note: format!("{n} candidates in, {txs} in the body"),
    })
}

// ---------------------------------------------------------------------------
// P-3: explorer rebuild
// ---------------------------------------------------------------------------

/// Time a full explorer rebuild over a chain of `height` blocks.
///
/// Phase 120 recorded that the rebuild asks for cumulative chain work per
/// block, and that each such call walks the chain from genesis — O(height) per
/// block, O(height²) over a rebuild.
pub fn explorer_rebuild(
    config: &BenchConfig,
    height: u64,
    name: &'static str,
) -> Result<Measurement, OpsError> {
    let mut cluster = Cluster::launch(ClusterConfig::rooted(
        1,
        config.root.join(format!("rebuild{height}")),
    ))?;
    if let Err(e) = cluster.mine_on(0, height) {
        let _ = cluster.shutdown();
        return Err(e);
    }
    let chain = cluster
        .node(0)
        .ok_or(OpsError::NotRunning(0))?
        .chain()
        .clone();
    let allocations = testnet::allocations();
    let mut samples = Vec::with_capacity(config.iterations);
    {
        let guard = chain.lock().map_err(|_| OpsError::Poisoned)?;
        for _ in 0..config.iterations {
            let mut fresh =
                crate::econ_explorer::Explorer::new(crate::econ_explorer::ExplorerConfig {
                    pow_limit: testnet::POW_LIMIT,
                    network: testnet::ADDRESS_NETWORK,
                });
            let started = Instant::now();
            crate::econ_explorer::rebuild::rebuild_from_chain(&mut fresh, &guard, &allocations)
                .map_err(|e| OpsError::Explorer(format!("{e:?}")))?;
            samples.push(started.elapsed().as_micros() as u64);
        }
    }
    cluster.shutdown()?;
    Ok(Measurement {
        name,
        unit: "full rebuild",
        samples_us: samples,
        note: format!("{height} block(s) from an empty index"),
    })
}

/// A fresh root for a scaling run.
pub fn scaling_root() -> std::path::PathBuf {
    unique_root("scaling")
}

// ---------------------------------------------------------------------------
// Phase 125A: what mining costs the listener
// ---------------------------------------------------------------------------

/// Two measurements of one mining run: how long a round takes, and how long the
/// chain lock is held during it.
///
/// Before Phase 125A these were the same number — a round held the lock from
/// the template to the connected block, grind included — so a node mining in a
/// loop was a node that could not answer its peers. The gap between the two
/// series below is the time a listener is now free to be served in.
pub fn mining_lock_hold(config: &BenchConfig) -> Result<Vec<Measurement>, OpsError> {
    use crate::econ_node::{Node, NodeConfig, WalletEncryption};

    let dir = config.root.join("minelock");
    std::fs::create_dir_all(&dir).map_err(|_| OpsError::Io("create the mining fixture"))?;
    // A disposable harness node: plaintext, chosen explicitly (M-13 OPEN-2).
    Node::init(&dir, Some(WalletEncryption::None)).map_err(OpsError::node)?;
    let mut cfg = NodeConfig::load(&NodeConfig::path_in(&dir)).map_err(OpsError::config)?;
    // No listeners: this measures the miner, not the network.
    cfg.services.p2p_enabled = false;
    cfg.services.relay_enabled = false;
    let mut node = Node::open(cfg).map_err(OpsError::node)?;

    let mut rounds = Vec::with_capacity(config.iterations);
    let mut holds = Vec::with_capacity(config.iterations);
    for _ in 0..config.iterations {
        let height = node.status().map_err(OpsError::node)?.height;
        let at = testnet::GENESIS_TIMESTAMP + 600 * (height + 1);
        let before = node.mining_lock_stats();
        let started = Instant::now();
        node.mine_once(at).map_err(OpsError::node)?;
        rounds.push(started.elapsed().as_micros() as u64);
        let after = node.mining_lock_stats();
        holds.push(after.total_micros.saturating_sub(before.total_micros));
    }
    let max_hold = node.mining_lock_stats().max_micros;
    node.shutdown().map_err(OpsError::node)?;

    Ok(vec![
        Measurement {
            name: "mining round (wall)",
            unit: "template + grind + connect",
            samples_us: rounds,
            note: "the whole round, which is what the lock used to cover".to_string(),
        },
        Measurement {
            name: "mining lock hold",
            unit: "per round, chain lock",
            samples_us: holds,
            note: format!("longest single hold {max_hold}us; the grind is outside it"),
        },
    ])
}
