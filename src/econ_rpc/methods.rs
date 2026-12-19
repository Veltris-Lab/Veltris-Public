//! The JSON-RPC method table and every handler (Phase 116).
//!
//! **Every handler is an adapter.** It parses parameters, calls exactly one
//! existing API, and shapes the result as JSON. Where a handler appears to do
//! more — `sendtoaddress`, `submitblock` — the extra steps are still calls into
//! existing code (`Wallet::create_transaction` + `Wallet::submit`;
//! `EconomicChain::connect_block` + the Phase-115 resynchronisation helpers).
//! Nothing here decides validity.

use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};

use super::errors::{self, RpcError};
use super::types::Params;
use super::{RpcNode, SharedNode};
use crate::MAX_SUPPLY_STARDUST;
use crate::block_body::{
    BlockBody, MAX_BLOCK_BODY_BYTES, SEQUENCE_FINAL, TX_VERSION, Transaction, TxInput, TxOutput,
};
use crate::block_template::{self, TemplateStats};
use crate::compact_target::decode_compact_target;
use crate::econ_address::Address;
use crate::econ_block::block_subsidy;
use crate::econ_chain::{ConnectOutcome, HeaderBodyStatus};
use crate::econ_wallet::{
    FeeChoice, SpendOutput, SpendRequest, TransactionPlan, TxStatus, WalletError,
};
use crate::header::{CanonicalHeader, HEADER_LEN};
use crate::utxo::OutPoint;

/// Every method this server exposes, with a one-line description. `help` renders
/// this table, and a test asserts the table and the dispatcher agree exactly.
pub const METHODS: &[(&str, &str)] = &[
    // -- chain (read-only) ------------------------------------------------
    ("getblockcount", "active economic height"),
    ("getbestblockhash", "active economic tip hash"),
    ("getblockhash", "block hash at a height"),
    ("getblock", "block header and body by hash"),
    ("getheader", "block header by hash"),
    ("getdifficulty", "current target, nBits, and difficulty"),
    (
        "getchaininfo",
        "chain identity, tips, issuance, and storage",
    ),
    ("gettxout", "an unspent output of the active UTXO set"),
    (
        "getrawtransaction",
        "a transaction from a block or the mempool",
    ),
    // -- network / mempool / mining (read-only) ---------------------------
    ("getpeerinfo", "peers this node is configured to use"),
    ("getnetworkinfo", "network identity and protocol families"),
    ("getmempoolinfo", "mempool size, bytes, orphans, and fees"),
    ("getmininginfo", "height, difficulty, and template inputs"),
    ("getminingstatus", "the most recently issued template"),
    // -- wallet (read-only) -----------------------------------------------
    ("getwalletinfo", "wallet identity, keys, and policy"),
    (
        "getbalance",
        "confirmed, available, immature, and pending balances",
    ),
    ("listunspent", "wallet-owned unspent outputs"),
    ("listtransactions", "wallet transaction history"),
    (
        "validateaddress",
        "whether an address is valid for this network",
    ),
    (
        "decodeaddress",
        "the network, version, and pkh of an address",
    ),
    // -- wallet (state-changing) ------------------------------------------
    ("getnewaddress", "generate a key and return its address"),
    ("importprivkey", "import a private key"),
    ("importpubkey", "import a watch-only public key"),
    ("importaddress", "watch an address without its key"),
    ("sendtoaddress", "create, sign, and submit a payment"),
    ("createrawtransaction", "assemble an unsigned transaction"),
    (
        "signrawtransaction",
        "sign a raw transaction with wallet keys",
    ),
    (
        "sendrawtransaction",
        "submit a raw transaction to the mempool",
    ),
    ("rescanblockchain", "rebuild wallet state from the chain"),
    // -- mining (state-changing) ------------------------------------------
    ("getblocktemplate", "a deterministic block template"),
    ("submitblock", "submit a mined block to the chain"),
    // -- node --------------------------------------------------------------
    ("stop", "request an orderly shutdown"),
    ("ping", "liveness check"),
    ("uptime", "seconds since the node started"),
    ("version", "software and protocol version"),
    ("help", "list every method"),
];

/// Dispatch one well-formed request against the shared node.
pub fn dispatch(node: &SharedNode, method: &str, params: &Params) -> Result<Value, RpcError> {
    // One lock for the whole call: readers and writers never interleave, so no
    // sequence of concurrent requests can leave the wallet or chain inconsistent.
    let mut guard = node.lock().map_err(|_| {
        RpcError::new(
            errors::NODE_UNAVAILABLE,
            "node state is unavailable after an internal failure",
        )
    })?;
    call(&mut guard, method, params)
}

/// The method table proper. Split out so tests can drive it without a lock.
pub fn call(n: &mut RpcNode, method: &str, p: &Params) -> Result<Value, RpcError> {
    match method {
        // ---------------- chain ----------------
        "getblockcount" => Ok(json!(n.chain.economic_tip().height)),
        "getbestblockhash" => Ok(json!(hex::encode(n.chain.economic_tip().hash))),
        "getblockhash" => get_block_hash(n, p),
        "getblock" => get_block(n, p),
        "getheader" => get_header(n, p),
        "getdifficulty" => get_difficulty(n),
        "getchaininfo" => get_chain_info(n),
        "gettxout" => get_tx_out(n, p),
        "getrawtransaction" => get_raw_transaction(n, p),
        // ---------------- network / mempool / mining ----------------
        "getpeerinfo" => Ok(Value::Array(
            n.peers
                .iter()
                .map(|peer| json!({ "id": peer.id, "addr": peer.addr }))
                .collect(),
        )),
        "getnetworkinfo" => get_network_info(n),
        "getmempoolinfo" => get_mempool_info(n),
        "getmininginfo" => get_mining_info(n),
        "getminingstatus" => get_mining_status(n),
        // ---------------- wallet (read) ----------------
        "getwalletinfo" => get_wallet_info(n),
        "getbalance" => get_balance(n),
        "listunspent" => list_unspent(n),
        "listtransactions" => list_transactions(n, p),
        "validateaddress" => validate_address(n, p),
        "decodeaddress" => decode_address(n, p),
        // ---------------- wallet (write) ----------------
        "getnewaddress" => get_new_address(n, p),
        "importprivkey" => import_priv_key(n, p),
        "importpubkey" => import_pub_key(n, p),
        "importaddress" => import_address(n, p),
        "sendtoaddress" => send_to_address(n, p),
        "createrawtransaction" => create_raw_transaction(n, p),
        "signrawtransaction" => sign_raw_transaction(n, p),
        "sendrawtransaction" => send_raw_transaction(n, p),
        "rescanblockchain" => rescan_blockchain(n),
        // ---------------- mining ----------------
        "getblocktemplate" => get_block_template(n, p),
        "submitblock" => submit_block(n, p),
        // ---------------- node ----------------
        "stop" => {
            n.stop.store(true, std::sync::atomic::Ordering::Relaxed);
            Ok(json!({ "stopping": true }))
        }
        "ping" => Ok(json!({ "pong": true })),
        "uptime" => Ok(json!(n.uptime_secs())),
        "version" => Ok(json!({
            "coin": crate::COIN_NAME,
            "ticker": crate::TICKER,
            "version": env!("CARGO_PKG_VERSION"),
            "rpc_version": super::types::JSONRPC_VERSION,
            "protocols": { "headers": "VFP1", "bodies": "VBP1", "transactions": "VTP1" },
        })),
        "help" => Ok(Value::Array(
            METHODS
                .iter()
                .map(|(m, d)| json!({ "method": m, "description": d }))
                .collect(),
        )),
        other => Err(RpcError::method_not_found(other)),
    }
}

// ---------------------------------------------------------------------------
// chain
// ---------------------------------------------------------------------------

fn get_block_hash(n: &RpcNode, p: &Params) -> Result<Value, RpcError> {
    let height = p.u64(0, "height")?;
    let hashes = n.chain.frozen_chain().block_hashes();
    match hashes.get(height as usize) {
        Some(h) => Ok(json!(hex::encode(h))),
        None => Err(RpcError::not_found("block height")),
    }
}

fn header_json(h: &CanonicalHeader, hash: &[u8; 32], status: Option<HeaderBodyStatus>) -> Value {
    json!({
        "hash": hex::encode(hash),
        "height": h.height,
        "previousblockhash": hex::encode(h.prev_hash),
        "merkleroot": hex::encode(h.merkle_root),
        "time": h.timestamp,
        "nbits": format!("{:08x}", h.nbits),
        "nonce": h.nonce,
        "status": status.map(status_name).unwrap_or("unknown"),
    })
}

fn status_name(s: HeaderBodyStatus) -> &'static str {
    match s {
        HeaderBodyStatus::HeaderOnly => "header-only",
        HeaderBodyStatus::BodyAvailable => "body-available",
        HeaderBodyStatus::EconomicallyValid => "economically-valid",
        HeaderBodyStatus::Active => "active",
        HeaderBodyStatus::InvalidBody => "invalid-body",
    }
}

fn tx_json(tx: &Transaction) -> Value {
    json!({
        "txid": hex::encode(tx.txid()),
        "wtxid": hex::encode(tx.wtxid()),
        "version": tx.version,
        "locktime": tx.locktime,
        "size": tx.serialize().len(),
        "coinbase": tx.is_coinbase(),
        "vin": tx.inputs.iter().map(|i| json!({
            "txid": hex::encode(i.prev_txid),
            "vout": i.prev_index,
            "pubkey": hex::encode(i.pubkey),
            "sequence": i.sequence,
        })).collect::<Vec<_>>(),
        "vout": tx.outputs.iter().enumerate().map(|(j, o)| json!({
            "n": j,
            "value": o.amount,
            "type": o.output_type,
            "pkh": hex::encode(o.pkh),
        })).collect::<Vec<_>>(),
    })
}

fn get_header(n: &RpcNode, p: &Params) -> Result<Value, RpcError> {
    let hash = p.hash32(0, "blockhash")?;
    let header = n
        .chain
        .header_by_hash(&hash)
        .ok_or_else(|| RpcError::not_found("block"))?;
    Ok(header_json(&header, &hash, n.chain.block_status(&hash)))
}

fn get_block(n: &RpcNode, p: &Params) -> Result<Value, RpcError> {
    let hash = p.hash32(0, "blockhash")?;
    let verbose = p.opt_bool(1, "verbose")?.unwrap_or(true);
    let header = n
        .chain
        .header_by_hash(&hash)
        .ok_or_else(|| RpcError::not_found("block"))?;
    let body = n.chain.body_by_hash(&hash);
    let mut out = header_json(&header, &hash, n.chain.block_status(&hash));
    let obj = out.as_object_mut().expect("header_json builds an object");
    match body {
        Some(b) => {
            obj.insert("size".into(), json!(b.serialize().len()));
            obj.insert("ntx".into(), json!(b.transactions.len()));
            if verbose {
                obj.insert(
                    "tx".into(),
                    Value::Array(b.transactions.iter().map(tx_json).collect()),
                );
            } else {
                obj.insert(
                    "tx".into(),
                    Value::Array(
                        b.transactions
                            .iter()
                            .map(|t| json!(hex::encode(t.txid())))
                            .collect(),
                    ),
                );
            }
        }
        None => {
            obj.insert("tx".into(), Value::Null);
            obj.insert("bodyavailable".into(), json!(false));
        }
    }
    Ok(out)
}

fn get_difficulty(n: &RpcNode) -> Result<Value, RpcError> {
    let tip_height = n.chain.economic_tip().height;
    let headers = n.chain.frozen_chain().headers();
    let header = headers
        .get(tip_height as usize)
        .ok_or_else(|| RpcError::not_found("tip header"))?;
    let pow_limit = n.chain.frozen_chain().params().pow_limit();
    let target = decode_compact_target(header.nbits, pow_limit)
        .map_err(|_| RpcError::new(errors::CHAIN_ERROR, "tip nBits is not decodable"))?;
    // Difficulty is a *display* ratio (pow_limit / target), not a consensus value:
    // consensus compares the digest against `target` and nothing else.
    let difficulty = pow_limit.checked_div(target).map(|d| d.to_hex());
    Ok(json!({
        "height": tip_height,
        "nbits": format!("{:08x}", header.nbits),
        "target": target.to_hex(),
        "powlimit": pow_limit.to_hex(),
        "difficulty": difficulty,
    }))
}

fn get_chain_info(n: &RpcNode) -> Result<Value, RpcError> {
    let status = n.chain.status();
    Ok(json!({
        // CYCLE-8 D-3. `network` is kept, with its existing value, because
        // the Snap and the Wallet Core adapter read it. What it holds is the
        // ADDRESS network -- so the private testnet reports "testnet" -- and
        // that is a name a client will mistake for the network id sooner or
        // later. Two additions fix it without breaking anything:
        // `addressnetwork` says what the value is, and `networkmagic` is an
        // unambiguous discriminator to key on. `chainid` already was one.
        "network": n.network.name(),
        "addressnetwork": n.network.name(),
        "networkmagic": format!("{:08x}", n.chain.network_magic()),
        "chainid": format!("{:08x}", n.chain_id()),
        "genesishash": hex::encode(status.genesis_hash),
        "headertip": {
            "hash": hex::encode(status.header_tip.hash),
            "height": status.header_tip.height,
            "totalwork": status.header_tip.total_work.to_hex(),
        },
        "economictip": {
            "hash": hex::encode(status.economic_tip.hash),
            "height": status.economic_tip.height,
            "utxocommitment": hex::encode(status.economic_tip.utxo_commitment),
        },
        "cumulativeissuance": status.economic_tip.cumulative_issuance,
        "maxsupply": MAX_SUPPLY_STARDUST,
        "nextsubsidy": block_subsidy(status.economic_tip.height + 1),
        "persistedbodies": n.chain.persisted_body_count(),
    }))
}

fn get_tx_out(n: &RpcNode, p: &Params) -> Result<Value, RpcError> {
    let txid = p.hash32(0, "txid")?;
    let vout = p.u64(1, "vout")?;
    let vout = u32::try_from(vout).map_err(|_| RpcError::invalid_params("vout is out of range"))?;
    let op = OutPoint::new(txid, vout);
    let coin = n
        .chain
        .utxo_set()
        .get(&op)
        .ok_or_else(|| RpcError::not_found("unspent output"))?;
    let tip = n.chain.economic_tip().height;
    Ok(json!({
        "txid": hex::encode(txid),
        "vout": vout,
        "value": coin.amount,
        "type": coin.output_type,
        "pkh": hex::encode(coin.pkh),
        "address": Address::p2pkh(n.network, coin.pkh).encode(),
        "heightcreated": coin.height_created,
        "coinbase": coin.is_coinbase,
        "confirmations": tip.saturating_sub(coin.height_created) + 1,
        "mine": n.wallet.owns(&coin.pkh),
    }))
}

fn get_raw_transaction(n: &RpcNode, p: &Params) -> Result<Value, RpcError> {
    let txid = p.hash32(0, "txid")?;
    let verbose = p.opt_bool(1, "verbose")?.unwrap_or(false);
    // The mempool first (cheapest), then the active chain's bodies.
    let found: Option<(Transaction, Option<(u64, [u8; 32])>)> = match n.mempool.get(&txid) {
        Some(tx) => Some((tx.clone(), None)),
        None => {
            let hashes = n.chain.frozen_chain().block_hashes();
            let tip = n.chain.economic_tip().height;
            let mut hit = None;
            for h in (0..=tip).rev() {
                let hash = hashes[h as usize];
                if let Some(body) = n.chain.body_by_hash(&hash) {
                    if let Some(tx) = body.transactions.iter().find(|t| t.txid() == txid) {
                        hit = Some((tx.clone(), Some((h, hash))));
                        break;
                    }
                }
            }
            hit
        }
    };
    let (tx, location) = found.ok_or_else(|| RpcError::not_found("transaction"))?;
    if !verbose {
        return Ok(json!(hex::encode(tx.serialize())));
    }
    let mut out = tx_json(&tx);
    let obj = out.as_object_mut().expect("tx_json builds an object");
    obj.insert("hex".into(), json!(hex::encode(tx.serialize())));
    match location {
        Some((height, hash)) => {
            obj.insert("blockhash".into(), json!(hex::encode(hash)));
            obj.insert("height".into(), json!(height));
            obj.insert(
                "confirmations".into(),
                json!(n.chain.economic_tip().height.saturating_sub(height) + 1),
            );
        }
        None => {
            obj.insert("confirmations".into(), json!(0));
            obj.insert("inmempool".into(), json!(true));
        }
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// network / mempool / mining
// ---------------------------------------------------------------------------

fn get_network_info(n: &RpcNode) -> Result<Value, RpcError> {
    Ok(json!({
        // CYCLE-8 D-3, as in get_chain_info above.
        "network": n.network.name(),
        "addressnetwork": n.network.name(),
        "chainid": format!("{:08x}", n.chain_id()),
        "networkmagic": format!("{:08x}", n.chain.network_magic()),
        "version": env!("CARGO_PKG_VERSION"),
        "protocols": ["VFP1", "VBP1", "VTP1"],
        "connections": n.peers.len(),
        "peers": n.peers.iter().map(|x| x.addr.clone()).collect::<Vec<_>>(),
        "relay": true,
    }))
}

fn get_mempool_info(n: &RpcNode) -> Result<Value, RpcError> {
    let s = n.mempool.stats();
    let relay = n.mempool.pending_relay();
    Ok(json!({
        "size": s.tx_count,
        "bytes": s.total_bytes,
        "orphans": s.orphan_count,
        "orphanbytes": s.orphan_bytes,
        "confirmedheight": n.mempool.confirmed_height(),
        "relayable": relay.txids.len(),
    }))
}

fn stats_json(s: &TemplateStats) -> Value {
    json!({
        "transactions": s.tx_count,
        "sizebytes": s.body_bytes,
        "weight": s.weight,
        "fees": s.total_fees,
        "subsidy": s.subsidy,
        "coinbasevalue": s.coinbase_amount,
        "mempooltransactions": s.mempool_txs,
        "truncated": s.truncated,
    })
}

/// Everything an external miner needs in order to compute a digest this
/// network will accept: the two VeltrisHash parameters and the network
/// magic that is mixed into every one.
///
/// CYCLE-8 D-1. No response published any of this. The parameters differ
/// between networks by a factor of 64 in memory and 128 in iterations, and
/// the magic differs in every byte, so a miner that guessed produced work
/// that was simply never valid -- with nothing in any reply to say so. One
/// function, used by all three responses below, so the three can never
/// disagree about what this node is hashing.
fn pow_identity(n: &RpcNode) -> Value {
    let pp = n.chain.pow_params();
    json!({
        "scratchpadbytes": pp.scratchpad_bytes,
        "iterations": pp.iterations,
        "networkmagic": format!("{:08x}", n.chain.network_magic()),
    })
}

fn get_mining_info(n: &RpcNode) -> Result<Value, RpcError> {
    let difficulty = get_difficulty(n)?;
    let s = n.mempool.stats();
    Ok(json!({
        "height": n.chain.economic_tip().height,
        "nextheight": n.chain.economic_tip().height + 1,
        "nextsubsidy": block_subsidy(n.chain.economic_tip().height + 1),
        "difficulty": difficulty,
        "mempooltransactions": s.tx_count,
        "maxblockbytes": MAX_BLOCK_BODY_BYTES,
        "hastemplate": n.template.is_some(),
        // CYCLE-8 D-1.
        "powparams": pow_identity(n),
    }))
}

fn get_mining_status(n: &RpcNode) -> Result<Value, RpcError> {
    match &n.template {
        None => Ok(json!({ "hastemplate": false })),
        Some(t) => Ok(json!({
            "hastemplate": true,
            "height": t.height,
            "previousblockhash": hex::encode(t.prev_hash),
            "merkleroot": hex::encode(t.merkle_root),
            "curtime": t.timestamp,
            "nbits": format!("{:08x}", t.nbits),
            "target": t.target.to_hex(),
            "stale": t.is_stale(&n.chain, &n.mempool),
            "stats": stats_json(&t.stats),
        })),
    }
}

// ---------------------------------------------------------------------------
// wallet (read)
// ---------------------------------------------------------------------------

fn get_wallet_info(n: &RpcNode) -> Result<Value, RpcError> {
    let b = n.wallet.balance();
    let policy = n.wallet.policy();
    let spendable = n
        .wallet
        .keyring()
        .keys()
        .filter(|k| k.is_spendable())
        .count();
    Ok(json!({
        "network": n.wallet.network().name(),
        "chainid": format!("{:08x}", n.wallet.chain_id()),
        "keys": n.wallet.keyring().len(),
        "spendablekeys": spendable,
        "locked": n.wallet.is_locked(),
        "tipheight": n.wallet.tip_height(),
        "tiphash": hex::encode(n.wallet.tip_hash()),
        "birthheight": n.wallet.birth_height(),
        "transactions": n.wallet.history().len(),
        "balance": {
            "confirmed": b.confirmed,
            "available": b.available,
            "immature": b.immature,
            "pendingincoming": b.pending_incoming,
            "pendingoutgoing": b.pending_outgoing,
        },
        "policy": {
            "feerate": policy.fee_rate,
            "minrelayfeerate": policy.min_relay_fee_rate,
            "dustthreshold": policy.dust_threshold,
            "maxinputs": policy.max_inputs,
        },
    }))
}

fn get_balance(n: &RpcNode) -> Result<Value, RpcError> {
    let b = n.wallet.balance();
    Ok(json!({
        "confirmed": b.confirmed,
        "available": b.available,
        "immature": b.immature,
        "pendingincoming": b.pending_incoming,
        "pendingoutgoing": b.pending_outgoing,
    }))
}

fn list_unspent(n: &RpcNode) -> Result<Value, RpcError> {
    // Ordered by outpoint (the wallet's own `BTreeMap` order): deterministic.
    let tip = n.wallet.tip_height();
    let out: Vec<Value> = n
        .wallet
        .confirmed_coins()
        .iter()
        .map(|(op, coin)| {
            json!({
                "txid": hex::encode(op.txid),
                "vout": op.index,
                "value": coin.amount,
                "pkh": hex::encode(coin.pkh),
                "address": Address::p2pkh(n.network, coin.pkh).encode(),
                "heightcreated": coin.height_created,
                "confirmations": tip.saturating_sub(coin.height_created) + 1,
                "coinbase": coin.is_coinbase,
                "mature": n.wallet.is_mature(coin),
                "pendingspend": n.wallet.pending_spends().contains(op),
                "spendable": n.wallet.is_mature(coin) && !n.wallet.pending_spends().contains(op),
            })
        })
        .collect();
    Ok(Value::Array(out))
}

fn list_transactions(n: &RpcNode, p: &Params) -> Result<Value, RpcError> {
    let limit = p.opt_u64(0, "count")?.unwrap_or(100).min(10_000) as usize;
    let tip = n.wallet.tip_height();
    // History is keyed by txid, so iteration is deterministic; confirmed entries
    // are ordered by height first so a client sees a sensible timeline.
    let mut rows: Vec<(u64, [u8; 32], Value)> = n
        .wallet
        .history()
        .values()
        .map(|r| {
            let (height, block) = match r.status {
                TxStatus::Pending => (u64::MAX, None),
                TxStatus::Confirmed { height, block } => (height, Some(block)),
            };
            let v = json!({
                "txid": hex::encode(r.txid),
                "status": if block.is_some() { "confirmed" } else { "pending" },
                "height": block.map(|_| height),
                "blockhash": block.map(hex::encode),
                "confirmations": r.confirmations(tip),
                "received": r.received_value(),
                "spent": r.spent_value(),
                "net": r.net_value().to_string(),
                "coinbase": r.is_coinbase,
            });
            (height, r.txid, v)
        })
        .collect();
    rows.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    Ok(Value::Array(
        rows.into_iter().take(limit).map(|(_, _, v)| v).collect(),
    ))
}

fn validate_address(n: &RpcNode, p: &Params) -> Result<Value, RpcError> {
    let text = p.string(0, "address")?;
    match Address::decode(&text) {
        Ok(a) => Ok(json!({
            "isvalid": true,
            "address": a.encode(),
            "network": a.network().name(),
            "forthisnetwork": a.network() == n.network,
            "pkh": hex::encode(a.pkh()),
            "ismine": n.wallet.owns(&a.pkh()),
        })),
        Err(e) => Ok(json!({
            "isvalid": false,
            "reason": e.to_string(),
        })),
    }
}

fn decode_address(n: &RpcNode, p: &Params) -> Result<Value, RpcError> {
    let text = p.string(0, "address")?;
    let a = Address::decode(&text).map_err(RpcError::from)?;
    Ok(json!({
        "address": a.encode(),
        "network": a.network().name(),
        "forthisnetwork": a.network() == n.network,
        "version": a.version(),
        "type": a.output_type(),
        "pkh": hex::encode(a.pkh()),
        "ismine": n.wallet.owns(&a.pkh()),
    }))
}

// ---------------------------------------------------------------------------
// wallet (write)
// ---------------------------------------------------------------------------

fn persist_wallet(n: &mut RpcNode) -> Result<(), RpcError> {
    n.wallet.save().map(|_| ()).map_err(RpcError::from)
}

fn get_new_address(n: &mut RpcNode, p: &Params) -> Result<Value, RpcError> {
    let label = p.opt_string(0, "label")?.unwrap_or_default();
    let a = n.wallet.new_address(&label);
    persist_wallet(n)?;
    Ok(json!({ "address": a.encode(), "pkh": hex::encode(a.pkh()) }))
}

fn import_priv_key(n: &mut RpcNode, p: &Params) -> Result<Value, RpcError> {
    let bytes = p.hex_blob(0, "privkey", 32)?;
    if bytes.len() != 32 {
        return Err(RpcError::invalid_params("privkey must be 32 bytes of hex"));
    }
    let mut key = [0u8; 32];
    key.copy_from_slice(&bytes);
    let label = p.opt_string(1, "label")?.unwrap_or_default();
    let a = n
        .wallet
        .import_private_key(key, &label)
        .map_err(RpcError::from)?;
    persist_wallet(n)?;
    Ok(json!({ "address": a.encode(), "pkh": hex::encode(a.pkh()) }))
}

fn import_pub_key(n: &mut RpcNode, p: &Params) -> Result<Value, RpcError> {
    let pubkey = p.hash32(0, "pubkey")?;
    let label = p.opt_string(1, "label")?.unwrap_or_default();
    let a = n.wallet.import_watch_only_pubkey(pubkey, &label);
    persist_wallet(n)?;
    Ok(json!({ "address": a.encode(), "pkh": hex::encode(a.pkh()) }))
}

fn import_address(n: &mut RpcNode, p: &Params) -> Result<Value, RpcError> {
    let text = p.string(0, "address")?;
    let a = Address::decode(&text).map_err(RpcError::from)?;
    n.wallet.import_watch_only(&a).map_err(RpcError::from)?;
    persist_wallet(n)?;
    Ok(json!({ "address": a.encode(), "pkh": hex::encode(a.pkh()), "watchonly": true }))
}

fn plan_json(plan: &TransactionPlan) -> Value {
    json!({
        "txid": hex::encode(plan.txid()),
        "inputs": plan.inputs.len(),
        "outputs": plan.unsigned.outputs.len(),
        "totalin": plan.total_in,
        "totalout": plan.total_out,
        "fee": plan.fee,
        "change": plan.change,
        "changeindex": plan.change_index,
        "size": plan.size,
    })
}

fn send_to_address(n: &mut RpcNode, p: &Params) -> Result<Value, RpcError> {
    let text = p.string(0, "address")?;
    let amount = p.u64(1, "amount")?;
    let fee = p.opt_u64(2, "fee")?;
    let address = n.wallet.parse_address(&text).map_err(RpcError::from)?;
    let request = SpendRequest {
        outputs: vec![SpendOutput::to_address(&address, amount)],
        fee: match fee {
            Some(f) => FeeChoice::Explicit(f),
            None => FeeChoice::Estimated,
        },
        change_to: None,
        locktime: p.opt_u64(3, "locktime")?.unwrap_or(0),
    };
    // Wallet APIs only: selection, construction, and signing all live there.
    let (plan, tx) = n
        .wallet
        .create_transaction(&request)
        .map_err(RpcError::from)?;
    let mempool = &mut n.mempool;
    n.wallet.submit(mempool, &tx).map_err(RpcError::from)?;
    let mut out = plan_json(&plan);
    out.as_object_mut()
        .expect("plan_json builds an object")
        .insert("hex".into(), json!(hex::encode(tx.serialize())));
    Ok(out)
}

fn create_raw_transaction(n: &RpcNode, p: &Params) -> Result<Value, RpcError> {
    // Assembly only: no selection, no fee policy, no keys — those are wallet
    // concerns and stay in the wallet.
    let inputs = p.array(0, "inputs")?;
    let outputs = p.array(1, "outputs")?;
    if inputs.is_empty() {
        return Err(RpcError::invalid_params("inputs must not be empty"));
    }
    if outputs.is_empty() {
        return Err(RpcError::invalid_params("outputs must not be empty"));
    }
    let mut vin = Vec::with_capacity(inputs.len());
    for (i, item) in inputs.iter().enumerate() {
        let o = item
            .as_object()
            .ok_or_else(|| RpcError::invalid_params(format!("input {i} must be an object")))?;
        let txid = o
            .get("txid")
            .and_then(|v| v.as_str())
            .ok_or_else(|| RpcError::invalid_params(format!("input {i} needs a txid")))?;
        let raw = hex::decode(txid)
            .map_err(|_| RpcError::invalid_params(format!("input {i} txid must be hex")))?;
        if raw.len() != 32 {
            return Err(RpcError::invalid_params(format!(
                "input {i} txid must be 32 bytes"
            )));
        }
        let mut prev_txid = [0u8; 32];
        prev_txid.copy_from_slice(&raw);
        let vout = o
            .get("vout")
            .and_then(|v| v.as_u64())
            .ok_or_else(|| RpcError::invalid_params(format!("input {i} needs a vout")))?;
        let prev_index = u32::try_from(vout)
            .map_err(|_| RpcError::invalid_params(format!("input {i} vout is out of range")))?;
        // The revealed public key comes from the wallet when it owns the coin;
        // otherwise the caller supplies it (it is public data).
        let pubkey = match o.get("pubkey").and_then(|v| v.as_str()) {
            Some(s) => {
                let b = hex::decode(s).map_err(|_| {
                    RpcError::invalid_params(format!("input {i} pubkey must be hex"))
                })?;
                if b.len() != 32 {
                    return Err(RpcError::invalid_params(format!(
                        "input {i} pubkey must be 32 bytes"
                    )));
                }
                let mut k = [0u8; 32];
                k.copy_from_slice(&b);
                k
            }
            None => {
                let op = OutPoint::new(prev_txid, prev_index);
                let coin = n.wallet.confirmed_coins().get(&op).ok_or_else(|| {
                    RpcError::invalid_params(format!(
                        "input {i} is not a wallet coin; supply its pubkey"
                    ))
                })?;
                n.wallet
                    .keyring()
                    .get(&coin.pkh)
                    .and_then(|k| k.pubkey)
                    .ok_or_else(|| {
                        RpcError::invalid_params(format!("input {i} has no known public key"))
                    })?
            }
        };
        vin.push(TxInput {
            prev_txid,
            prev_index,
            pubkey,
            signature: [0u8; 64],
            sequence: SEQUENCE_FINAL,
        });
    }
    let mut vout = Vec::with_capacity(outputs.len());
    for (i, item) in outputs.iter().enumerate() {
        let o = item
            .as_object()
            .ok_or_else(|| RpcError::invalid_params(format!("output {i} must be an object")))?;
        let address = o
            .get("address")
            .and_then(|v| v.as_str())
            .ok_or_else(|| RpcError::invalid_params(format!("output {i} needs an address")))?;
        let a = Address::decode_for(address, n.network).map_err(RpcError::from)?;
        let amount = o
            .get("amount")
            .and_then(|v| v.as_u64())
            .ok_or_else(|| RpcError::invalid_params(format!("output {i} needs an amount")))?;
        vout.push(TxOutput {
            amount,
            output_type: a.output_type(),
            pkh: a.pkh(),
        });
    }
    let tx = Transaction {
        version: TX_VERSION,
        inputs: vin,
        outputs: vout,
        locktime: p.opt_u64(2, "locktime")?.unwrap_or(0),
    };
    Ok(json!({ "hex": hex::encode(tx.serialize()), "txid": hex::encode(tx.txid()) }))
}

fn decode_tx(bytes: &[u8]) -> Result<Transaction, RpcError> {
    Transaction::deserialize(bytes).map_err(|e| {
        RpcError::new(
            errors::INVALID_TRANSACTION,
            format!("transaction could not be decoded: {e}"),
        )
    })
}

fn sign_raw_transaction(n: &RpcNode, p: &Params) -> Result<Value, RpcError> {
    let bytes = p.hex_blob(0, "hex", MAX_BLOCK_BODY_BYTES)?;
    let tx = decode_tx(&bytes)?;
    // Rebuild the plan the wallet would have produced, from the wallet's own
    // coins, and let `Wallet::authorize` do the signing. No signing logic here.
    let mut inputs = Vec::with_capacity(tx.inputs.len());
    let mut total_in: u64 = 0;
    for (i, input) in tx.inputs.iter().enumerate() {
        let op = OutPoint::new(input.prev_txid, input.prev_index);
        let coin = n
            .wallet
            .confirmed_coins()
            .get(&op)
            .cloned()
            .ok_or_else(|| RpcError::from(WalletError::UnknownInput { outpoint: op }))?;
        total_in = total_in.checked_add(coin.amount).ok_or_else(|| {
            RpcError::invalid_params(format!("input {i} overflows the input total"))
        })?;
        inputs.push((op, coin));
    }
    let total_out: u64 = tx
        .outputs
        .iter()
        .try_fold(0u64, |a, o| a.checked_add(o.amount))
        .ok_or_else(|| RpcError::invalid_params("outputs overflow"))?;
    let fee = total_in
        .checked_sub(total_out)
        .ok_or_else(|| RpcError::invalid_params("outputs exceed inputs"))?;
    let size = tx.serialize().len();
    let plan = TransactionPlan {
        unsigned: tx,
        inputs,
        total_in,
        total_out,
        fee,
        change: 0,
        change_index: None,
        size,
    };
    let signed = n.wallet.authorize(&plan).map_err(RpcError::from)?;
    Ok(json!({
        "hex": hex::encode(signed.serialize()),
        "txid": hex::encode(signed.txid()),
        "complete": true,
        "fee": fee,
    }))
}

fn send_raw_transaction(n: &mut RpcNode, p: &Params) -> Result<Value, RpcError> {
    let bytes = p.hex_blob(0, "hex", MAX_BLOCK_BODY_BYTES)?;
    let tx = decode_tx(&bytes)?;
    let txid = tx.txid();
    // Admission is the mempool's, always: never a shortcut around it.
    let mempool = &mut n.mempool;
    n.wallet.submit(mempool, &tx).map_err(RpcError::from)?;
    Ok(json!({ "txid": hex::encode(txid) }))
}

fn rescan_blockchain(n: &mut RpcNode) -> Result<Value, RpcError> {
    let chain = &n.chain;
    n.wallet.rescan(chain).map_err(RpcError::from)?;
    let mempool = &n.mempool;
    n.wallet.sync_mempool(mempool);
    Ok(json!({
        "height": n.wallet.tip_height(),
        "transactions": n.wallet.history().len(),
        "coins": n.wallet.confirmed_coins().len(),
    }))
}

// ---------------------------------------------------------------------------
// mining
// ---------------------------------------------------------------------------

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// The byte offset of the nonce inside a serialized header.
///
/// CYCLE-8 D-1. An external miner has to write the nonce into the header
/// bytes it was handed, and until now it had to derive this offset from the
/// header layout by hand -- a number that is right until the day the header
/// changes, and whose being wrong looks exactly like bad luck. Published
/// with the template so the miner reads it instead of knowing it.
const NONCE_BYTE_OFFSET: usize = 84;

fn get_block_template(n: &mut RpcNode, p: &Params) -> Result<Value, RpcError> {
    // `curtime` may be supplied so a caller can obtain a byte-identical template.
    let now = p.opt_u64(0, "curtime")?.unwrap_or_else(unix_now);
    let template = n
        .builder
        .build(&n.chain, &n.mempool, now)
        .map_err(|e| RpcError::new(errors::TEMPLATE_ERROR, format!("no template: {e}")))?;
    let value = json!({
        "height": template.height,
        "previousblockhash": hex::encode(template.prev_hash),
        "merkleroot": hex::encode(template.merkle_root),
        "curtime": template.timestamp,
        "nbits": format!("{:08x}", template.nbits),
        "target": template.target.to_hex(),
        "coinbasevalue": template.stats.coinbase_amount,
        "stats": stats_json(&template.stats),
        // CYCLE-8 D-1. Repeated here on purpose: a miner that fetches only
        // a template must not have to know to ask a second method for the
        // parameters the template is hashed under.
        "powparams": pow_identity(n),
        "noncebyteoffset": NONCE_BYTE_OFFSET,
        "headerhex": hex::encode(template.header_with_nonce(0).serialize()),
        "bodyhex": hex::encode(template.body.serialize()),
        "transactions": template
            .body
            .transactions
            .iter()
            .skip(1)
            .map(|t| json!({
                "txid": hex::encode(t.txid()),
                "hex": hex::encode(t.serialize()),
            }))
            .collect::<Vec<_>>(),
    });
    n.template = Some(template);
    Ok(value)
}

fn submit_block(n: &mut RpcNode, p: &Params) -> Result<Value, RpcError> {
    let header_bytes = p.hex_blob(0, "header", HEADER_LEN)?;
    if header_bytes.len() != HEADER_LEN {
        return Err(RpcError::invalid_params(format!(
            "header must be {HEADER_LEN} bytes of hex"
        )));
    }
    let body_bytes = p.hex_blob(1, "body", MAX_BLOCK_BODY_BYTES)?;
    let body = BlockBody::deserialize(&body_bytes).map_err(|e| {
        RpcError::new(
            errors::INVALID_BLOCK,
            format!("body could not be decoded: {e}"),
        )
    })?;
    let header = CanonicalHeader::deserialize(&header_bytes)
        .map_err(|_| RpcError::new(errors::INVALID_BLOCK, "header could not be decoded"))?;

    // A candidate that no longer builds on the active tip is stale: say so
    // plainly instead of quietly recording a side branch.
    let tip = n.chain.economic_tip();
    if header.prev_hash != tip.hash {
        return Err(RpcError::new(
            errors::STALE_TEMPLATE,
            format!(
                "block builds on {} but the active tip is {}",
                hex::encode(header.prev_hash),
                hex::encode(tip.hash)
            ),
        ));
    }

    let confirmed: Vec<[u8; 32]> = body.transactions.iter().skip(1).map(|t| t.txid()).collect();
    let connected = body.clone();
    // The existing connect path decides everything.
    let outcome = n
        .chain
        .connect_block(&header_bytes, body)
        .map_err(RpcError::from)?;

    // Keep the mempool and wallet in step with the new tip, using the Phase-114
    // and Phase-115 helpers rather than touching their state directly.
    block_template::resync_mempool(&n.chain, &mut n.mempool, &confirmed, &[]);
    let tip = n.chain.economic_tip();
    match outcome {
        // The ordinary case: the wallet's own incremental connect, which updates
        // coins *and* history without replaying anything.
        ConnectOutcome::Extended { new_height } => {
            n.wallet.connect_block(new_height, tip.hash, &connected);
        }
        // A reorganization moved more than this one block, so re-derive from the
        // authoritative chain state — the Phase-115 convergence path.
        ConnectOutcome::Reorganized { .. } => {
            let chain = &n.chain;
            n.wallet.sync_from_chain_state(chain);
        }
        _ => {}
    }
    let mempool = &n.mempool;
    n.wallet.sync_mempool(mempool);
    n.template = None;

    let (kind, height) = match outcome {
        ConnectOutcome::Extended { new_height } => ("extended", new_height),
        ConnectOutcome::Reorganized { new_height, .. } => ("reorganized", new_height),
        ConnectOutcome::BodyStored => ("stored", n.chain.economic_tip().height),
        ConnectOutcome::HeaderStored => ("header-stored", n.chain.economic_tip().height),
        ConnectOutcome::SideBranch => ("side-branch", n.chain.economic_tip().height),
    };
    Ok(json!({
        "accepted": kind == "extended" || kind == "reorganized",
        "outcome": kind,
        "height": height,
        "hash": hex::encode(n.chain.economic_tip().hash),
    }))
}
