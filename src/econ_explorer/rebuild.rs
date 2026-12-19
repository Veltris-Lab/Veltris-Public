//! The indexing engine: connect, disconnect, rebuild, and verify (Phase 117).
//!
//! **The chain is authoritative; this is derived.** Two paths exist and they must
//! agree:
//!
//! - **incremental** — [`connect_block`] / [`disconnect_block`], driven by chain
//!   events, cheap and exact;
//! - **rebuild** — [`rebuild_from_chain`], which discards everything and replays
//!   the canonical chain from genesis.
//!
//! A property test asserts the two produce byte-identical indexes (same
//! [`Explorer::commitment`]), and [`verify_against_chain`] proves the result
//! matches the chain's own UTXO set entry by entry. When anything disagrees, the
//! answer is always to rebuild — never to trust the index.

use crate::block_body::BlockBody;
use crate::econ_chain::EconomicChain;
use crate::header::CanonicalHeader;
use crate::u256::U256;
use crate::utxo::{OutPoint, UtxoSet};

use super::block_index::BlockRecord;
use super::tx_index::TxRecord;
use super::{Explorer, ExplorerError, RebuildReason, VerificationFailure};

/// Index one block that extends the indexed tip.
///
/// `work` is the cumulative chain work at this block, from the frozen
/// [`cumulative_work`] helper (which reuses `chain_work::block_work`/`add_work`).
pub fn connect_block(
    e: &mut Explorer,
    header: &CanonicalHeader,
    hash: [u8; 32],
    body: &BlockBody,
    work: U256,
) -> Result<(), ExplorerError> {
    let height = header.height;
    let body_bytes = body.serialize();
    let mut block_fees: u64 = 0;
    let mut coinbase_value: u64 = 0;

    for (position, tx) in body.transactions.iter().enumerate() {
        let txid = tx.txid();
        let is_coinbase = position == 0;
        let mut input_value: u128 = 0;
        let mut output_value: u64 = 0;

        // Inputs: mark the spent outputs and attribute the spend to their owners.
        if !is_coinbase {
            for input in &tx.inputs {
                let outpoint = OutPoint::new(input.prev_txid, input.prev_index);
                let (_, _, addresses, utxos) = e.parts();
                let spent = utxos.spend(&outpoint, height, txid)?;
                input_value += spent.amount as u128;
                addresses.debit(spent.pkh, outpoint, spent.amount);
                addresses.touch(spent.pkh, txid);
            }
        }

        // Outputs: create them and attribute them to exactly the pkh they lock to.
        for (j, out) in tx.outputs.iter().enumerate() {
            let outpoint = OutPoint::new(txid, j as u32);
            output_value = output_value.saturating_add(out.amount);
            let coin = crate::utxo::Utxo {
                amount: out.amount,
                output_type: out.output_type,
                pkh: out.pkh,
                height_created: height,
                is_coinbase,
            };
            let (_, _, addresses, utxos) = e.parts();
            utxos.create(outpoint, &coin, height, is_coinbase);
            addresses.credit(out.pkh, outpoint, out.amount);
            addresses.touch(out.pkh, txid);
        }

        let fee = if is_coinbase {
            coinbase_value = output_value;
            0
        } else {
            let f = input_value.saturating_sub(output_value as u128);
            block_fees = block_fees.saturating_add(f.min(u64::MAX as u128) as u64);
            f.min(u64::MAX as u128) as u64
        };

        let (_, txs, _, _) = e.parts();
        txs.insert(TxRecord {
            txid,
            block_hash: hash,
            height,
            position: position as u32,
            is_coinbase,
            size: tx.serialize().len() as u32,
            fee,
            input_count: tx.inputs.len() as u32,
            output_count: tx.outputs.len() as u32,
            output_value,
        });
    }

    let (blocks, _, _, _) = e.parts();
    blocks.insert(BlockRecord {
        height,
        hash,
        parent: header.prev_hash,
        timestamp: header.timestamp,
        nbits: header.nbits,
        work,
        tx_count: body.transactions.len() as u32,
        size: body_bytes.len() as u32,
        fees: block_fees,
        coinbase_value,
    });

    // Net new coins this block minted: Σcoinbase − fees (the frozen §8 reading).
    e.add_issuance(coinbase_value as i128 - block_fees as i128);
    e.add_block_bytes(body_bytes.len() as i128);
    e.set_tip(height, hash);
    Ok(())
}

/// Index the bodyless genesis header.
pub fn connect_genesis(e: &mut Explorer, header: &CanonicalHeader, hash: [u8; 32], work: U256) {
    let (blocks, _, _, _) = e.parts();
    blocks.insert(BlockRecord {
        height: 0,
        hash,
        parent: [0u8; 32],
        timestamp: header.timestamp,
        nbits: header.nbits,
        work,
        tx_count: 0,
        size: 0,
        fees: 0,
        coinbase_value: 0,
    });
    e.set_genesis(hash);
    e.set_tip(0, hash);
}

/// Reverse a block exactly, leaving the index identical to one that never saw it.
///
/// `parent_height`/`parent_hash` become the new indexed tip.
pub fn disconnect_block(
    e: &mut Explorer,
    hash: [u8; 32],
    body: &BlockBody,
    parent_height: u64,
    parent_hash: [u8; 32],
) -> Result<(), ExplorerError> {
    let record = *e
        .blocks()
        .by_hash(&hash)
        .ok_or(ExplorerError::MissingBlockHash { hash })?;

    // Reverse in the opposite order to `connect_block`.
    for (position, tx) in body.transactions.iter().enumerate().rev() {
        let txid = tx.txid();
        let is_coinbase = position == 0;

        // Undo the outputs this transaction created.
        for (j, out) in tx.outputs.iter().enumerate() {
            let outpoint = OutPoint::new(txid, j as u32);
            let (_, _, addresses, utxos) = e.parts();
            utxos.remove(&outpoint);
            addresses.uncredit(&out.pkh, &outpoint, out.amount);
            addresses.untouch(&out.pkh, &txid);
        }

        // Undo the spends it made.
        if !is_coinbase {
            for input in &tx.inputs {
                let outpoint = OutPoint::new(input.prev_txid, input.prev_index);
                let (_, _, addresses, utxos) = e.parts();
                if let Some(restored) = utxos.unspend(&outpoint) {
                    addresses.undebit(&restored.pkh, &outpoint, restored.amount);
                    addresses.untouch(&restored.pkh, &txid);
                }
            }
        }

        let (_, txs, _, _) = e.parts();
        txs.remove(&txid);
    }

    let (blocks, _, _, _) = e.parts();
    blocks.remove(record.height);
    e.add_issuance(-(record.coinbase_value as i128) + record.fees as i128);
    e.add_block_bytes(-(record.size as i128));
    e.set_tip(parent_height, parent_hash);
    Ok(())
}

/// Discard everything and replay the canonical chain from genesis.
///
/// `genesis_utxos` is the chain's genesis allocation (empty on Veltris mainnet —
/// there is no premine); it is seeded before the first body because those coins
/// exist in no block.
pub fn rebuild_from_chain(
    e: &mut Explorer,
    chain: &EconomicChain,
    genesis_utxos: &UtxoSet,
) -> Result<(), ExplorerError> {
    let config = *e.config();
    *e = Explorer::new(config);

    let headers = chain.frozen_chain().headers();
    let hashes = chain.frozen_chain().block_hashes();
    let genesis_header = headers
        .first()
        .ok_or(ExplorerError::RebuildRequired(RebuildReason::Empty))?;
    // One running total across the whole rebuild, rather than one walk from
    // genesis per block (Phase 124, finding P-3). Same headers, same order, same
    // arithmetic — so the same work value lands on every block.
    let pow_limit = chain.frozen_chain().params().pow_limit();
    let mut work = extend_work(U256::ZERO, genesis_header, pow_limit);
    connect_genesis(e, genesis_header, hashes[0], work);
    e.seed_genesis(genesis_utxos);

    let tip = chain.economic_tip();
    for height in 1..=tip.height {
        let hash = hashes[height as usize];
        let header = headers[height as usize];
        let body = chain
            .body_by_hash(&hash)
            .ok_or(ExplorerError::MissingBody { height, hash })?;
        // Chain work comes from the frozen chain, never recomputed here.
        work = extend_work(work, &header, pow_limit);
        connect_block(e, &header, hash, &body, work)?;
    }
    Ok(())
}

/// Advance an existing index to the chain's tip without rebuilding, when the
/// index is a prefix of the active chain. Returns how many blocks were added.
pub fn update_to_chain(e: &mut Explorer, chain: &EconomicChain) -> Result<usize, ExplorerError> {
    let tip = chain.economic_tip();
    let hashes = chain.frozen_chain().block_hashes();
    let headers = chain.frozen_chain().headers();

    if e.is_empty() {
        return Err(ExplorerError::RebuildRequired(RebuildReason::Empty));
    }
    if e.genesis_hash() != hashes[0] {
        return Err(ExplorerError::RebuildRequired(
            RebuildReason::GenesisMismatch,
        ));
    }
    if e.tip_height() > tip.height {
        return Err(ExplorerError::RebuildRequired(
            RebuildReason::IndexAheadOfChain {
                index_height: e.tip_height(),
                chain_height: tip.height,
            },
        ));
    }
    // The indexed tip must still be on the active branch, or the chain reorganized
    // under us and only a rebuild (or explicit disconnects) is correct.
    if hashes[e.tip_height() as usize] != e.tip_hash() {
        return Err(ExplorerError::RebuildRequired(RebuildReason::TipNotOnChain));
    }

    // The base is computed once, for the block the index already holds; every
    // block after it extends the running total (Phase 124, finding P-3). An
    // extension of k blocks over a chain of height h was O(k·h) and is now
    // O(h + k) — the same values, because it is the same sum.
    let pow_limit = chain.frozen_chain().params().pow_limit();
    let mut work = cumulative_work(chain, e.tip_height());
    let mut added = 0usize;
    for height in (e.tip_height() + 1)..=tip.height {
        let hash = hashes[height as usize];
        let header = headers[height as usize];
        let body = chain
            .body_by_hash(&hash)
            .ok_or(ExplorerError::MissingBody { height, hash })?;
        work = extend_work(work, &header, pow_limit);
        connect_block(e, &header, hash, &body, work)?;
        added += 1;
    }
    Ok(added)
}

/// Bring the index to the chain's tip whatever happened: extend when the index is
/// still a prefix of the active branch, rebuild when it is not. This is the
/// convergence path after a reorganization.
pub fn sync_to_chain(
    e: &mut Explorer,
    chain: &EconomicChain,
    genesis_utxos: &UtxoSet,
) -> Result<(), ExplorerError> {
    match update_to_chain(e, chain) {
        Ok(_) => Ok(()),
        Err(ExplorerError::RebuildRequired(_)) => rebuild_from_chain(e, chain, genesis_utxos),
        Err(other) => Err(other),
    }
}

/// Prove the index agrees with the chain: same tip, and the same live outputs
/// entry for entry. Cached index data is never trusted over chain data — this is
/// how that is checked rather than assumed.
pub fn verify_against_chain(e: &Explorer, chain: &EconomicChain) -> Result<(), ExplorerError> {
    let tip = chain.economic_tip();
    if e.tip_height() != tip.height || e.tip_hash() != tip.hash {
        return Err(ExplorerError::VerificationFailed(
            VerificationFailure::TipMismatch {
                index_height: e.tip_height(),
                chain_height: tip.height,
            },
        ));
    }
    let chain_utxos = chain.utxo_set();
    if e.outputs().live_count() != chain_utxos.len() {
        return Err(ExplorerError::VerificationFailed(
            VerificationFailure::UtxoCountMismatch {
                index_count: e.outputs().live_count(),
                chain_count: chain_utxos.len(),
            },
        ));
    }
    for (outpoint, coin) in chain_utxos.iter() {
        match e.outputs().get(outpoint) {
            Some(record) if record.is_live() && &record.as_utxo() == coin => {}
            _ => {
                return Err(ExplorerError::VerificationFailed(
                    VerificationFailure::UtxoMismatch {
                        outpoint: *outpoint,
                    },
                ));
            }
        }
    }
    if e.indexed_issuance() != tip.cumulative_issuance {
        return Err(ExplorerError::VerificationFailed(
            VerificationFailure::IssuanceMismatch {
                index: e.indexed_issuance(),
                chain: tip.cumulative_issuance,
            },
        ));
    }
    Ok(())
}

/// Cumulative chain work up to and including `height`, using the frozen
/// [`crate::chain_work`] functions — the same `block_work`/`add_work` the chain
/// itself sums, so this is reuse, not a second implementation. It is computed
/// rather than read back because the chain exposes cumulative work only at its
/// tip, and a rebuild must reproduce the value every block carried when it *was*
/// the tip.
pub fn cumulative_work(chain: &EconomicChain, height: u64) -> U256 {
    let pow_limit = chain.frozen_chain().params().pow_limit();
    let headers = chain.frozen_chain().headers();
    let mut total = U256::ZERO;
    for header in headers.iter().take(height as usize + 1) {
        total = extend_work(total, header, pow_limit);
    }
    total
}

/// Add one header's work to a running total — the single step
/// [`cumulative_work`] repeats, lifted so a caller walking every height can
/// carry the total forward instead of recomputing it (Phase 124, finding P-3).
///
/// **Identical arithmetic, identical order.** A header whose `nbits` will not
/// decode, or whose work is unrepresentable, contributes nothing — exactly the
/// two `continue`s the loop above has always taken. Chain work is a sum, and a
/// running sum over the same headers in the same order gives the same `U256`,
/// so no chain-work value changes anywhere. The frozen
/// [`crate::chain_work`] helpers do the arithmetic, as before.
fn extend_work(total: U256, header: &CanonicalHeader, pow_limit: U256) -> U256 {
    let Ok(target) = crate::compact_target::decode_compact_target(header.nbits, pow_limit) else {
        return total;
    };
    match crate::chain_work::block_work(target) {
        Some(w) => crate::chain_work::add_work(total, w),
        None => total,
    }
}
