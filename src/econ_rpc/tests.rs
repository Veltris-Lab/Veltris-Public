// Tests for the deterministic JSON-RPC node API (Phase 116).

use super::methods::{METHODS, call};
use super::server::{RpcServer, handle_body};
use super::types::{Params, parse_incoming};
use super::{PeerEntry, RpcNode, SharedNode, share};

use crate::block_template::{BlockTemplateBuilder, TemplateConfig, mine_template};
use crate::econ_address::{Address, AddressNetwork};
use crate::econ_chain::{EconomicChain, EconomicChainConfig};
use crate::econ_mempool::{Mempool, MempoolConfig};
use crate::econ_wallet::Wallet;
use crate::frozen_chain::GenesisSpec;
use crate::header::CanonicalHeader;
use crate::u256::U256;
use crate::utxo::{OutPoint, Utxo, UtxoSet};
use crate::veltrishash::VeltrisHashParams;

use serde_json::{Value, json};
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

const MAGIC: u32 = 0x5445_5354; // "TEST"
const POW_LIMIT: U256 = U256::pow2(255);
const T0: u64 = 1_700_000_000;
const NET: AddressNetwork = AddressNetwork::Testnet;
const COIN: u64 = 1_000_000;
const KEY: u8 = 11;
const HASH_BUDGET: u64 = 100_000;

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

/// A directory no other run can collide with (pids are recycled on Windows and
/// these outlive the run — the Phase-115 lesson).
fn tmpdir(tag: &str) -> PathBuf {
    static N: AtomicU64 = AtomicU64::new(0);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let dir = std::env::temp_dir().join(format!(
        "vltr_rpc_{tag}_{}_{}_{}",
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

/// A node context with `coins` spendable coins and a persistent wallet file.
fn node_in(dir: &PathBuf, coins: u8) -> RpcNode {
    let chain = EconomicChain::open(chain_config(coins), dir).unwrap();
    let mut wallet = Wallet::open(&dir.join("wallet.vwlt"), NET, MAGIC).unwrap();
    wallet.import_private_key([KEY; 32], "primary").unwrap();
    wallet.save().unwrap();
    wallet.sync_from_chain_state(&chain);
    let mut mempool = Mempool::new(MempoolConfig::default(), MAGIC);
    mempool.update_chain(
        chain.utxo_set().clone(),
        chain.economic_tip().height,
        &[],
        &[],
    );
    wallet.sync_mempool(&mempool);
    let builder = BlockTemplateBuilder::new(TemplateConfig::for_payout(pkh_of(KEY)));
    let mut n = RpcNode::new(chain, mempool, wallet, builder);
    n.peers = vec![PeerEntry {
        id: 1,
        addr: "127.0.0.1:19999".into(),
    }];
    n
}

fn fixture(tag: &str, coins: u8) -> (SharedNode, PathBuf) {
    let dir = tmpdir(tag);
    let node = node_in(&dir, coins);
    (share(node), dir)
}

// -- request helpers --------------------------------------------------------

fn req(method: &str, params: Value) -> String {
    json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params}).to_string()
}

fn parse(text: &str) -> Value {
    serde_json::from_str(text).expect("the server must always emit valid JSON")
}

/// Call a method and require success.
fn ok(node: &SharedNode, method: &str, params: Value) -> Value {
    let body = handle_body(node, &req(method, params)).expect("a request must answer");
    let v = parse(&body);
    assert_eq!(v["jsonrpc"], "2.0");
    assert!(v.get("error").is_none(), "{method} failed: {}", v["error"]);
    v["result"].clone()
}

/// Call a method and require a specific error code.
fn err(node: &SharedNode, method: &str, params: Value, code: i64) -> Value {
    let body = handle_body(node, &req(method, params)).expect("a request must answer");
    let v = parse(&body);
    assert_eq!(
        v["error"]["code"], code,
        "{method} gave {} (expected {code})",
        v["error"]
    );
    v["error"].clone()
}

/// Mine and submit one block through the RPC (template → grind → submitblock).
fn mine_via_rpc(node: &SharedNode) -> Value {
    let height = ok(node, "getblockcount", json!([])).as_u64().unwrap() + 1;
    let _ = ok(node, "getblocktemplate", json!([T0 + 600 * height]));
    let template = {
        let guard = node.lock().unwrap();
        guard.template.clone().expect("getblocktemplate caches it")
    };
    let stop = AtomicBool::new(false);
    let mined =
        mine_template(&template, 0, HASH_BUDGET, &stop).expect("test difficulty is trivial");
    ok(
        node,
        "submitblock",
        json!([
            hex::encode(mined.serialized_header),
            hex::encode(mined.body.serialize())
        ]),
    )
}

/// The credential the socket tests configure. Not a secret: it exists so the
/// positive path is exercised, and so the refusal tests have something to omit.
const TEST_TOKEN: &str = "m14-test-credential";

/// A minimal HTTP POST client (this repo carries no HTTP client crate).
fn post(addr: &std::net::SocketAddr, body: &str) -> (u16, String) {
    post_as(addr, body, None)
}

/// POST with an optional bearer credential, for the M-14 authorization tests.
fn post_as(addr: &std::net::SocketAddr, body: &str, token: Option<&str>) -> (u16, String) {
    let mut stream = TcpStream::connect(addr).expect("the server must accept");
    let request = format!(
        "POST / HTTP/1.1\r\nHost: {addr}\r\nContent-Type: application/json\r\n{}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
        match token {
            Some(t) => format!("Authorization: Bearer {t}\r\n"),
            None => String::new(),
        },
        body.len()
    );
    stream.write_all(request.as_bytes()).unwrap();
    stream.flush().unwrap();
    let mut raw = String::new();
    stream.read_to_string(&mut raw).unwrap();
    let (head, payload) = raw.split_once("\r\n\r\n").unwrap_or((raw.as_str(), ""));
    let status: u16 = head
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    (status, payload.to_string())
}

// ============================== protocol ==============================

#[test]
fn a_single_request_answers_with_its_id() {
    let (node, _d) = fixture("single", 1);
    let body = handle_body(&node, &req("getblockcount", json!([]))).unwrap();
    let v = parse(&body);
    assert_eq!(v["jsonrpc"], "2.0");
    assert_eq!(v["id"], 1);
    assert_eq!(v["result"], 0);
}

#[test]
fn every_id_shape_is_echoed_exactly() {
    let (node, _d) = fixture("ids", 1);
    for id in [json!(7), json!("abc"), json!(null), json!(-3)] {
        let body = json!({"jsonrpc":"2.0","id":id,"method":"ping"}).to_string();
        let v = parse(&handle_body(&node, &body).unwrap());
        assert_eq!(v["id"], id, "the id must be echoed unchanged");
        assert_eq!(v["result"]["pong"], true);
    }
}

#[test]
fn a_notification_produces_no_response() {
    let (node, _d) = fixture("notify", 1);
    // No id: executed, nothing returned.
    let body = json!({"jsonrpc":"2.0","method":"getnewaddress","params":["x"]}).to_string();
    assert!(handle_body(&node, &body).is_none());
    // It really ran.
    let info = ok(&node, "getwalletinfo", json!([]));
    assert_eq!(info["keys"], 2);

    // Even a failing notification stays silent (JSON-RPC 2.0 section 4.1).
    let body = json!({"jsonrpc":"2.0","method":"nosuchmethod"}).to_string();
    assert!(handle_body(&node, &body).is_none());
}

#[test]
fn batches_answer_in_order_and_skip_notifications() {
    let (node, _d) = fixture("batch", 1);
    let body = json!([
        {"jsonrpc":"2.0","id":1,"method":"getblockcount"},
        {"jsonrpc":"2.0","method":"ping"},
        {"jsonrpc":"2.0","id":"two","method":"getbestblockhash"},
        {"jsonrpc":"2.0","id":3,"method":"nosuchmethod"},
        {"jsonrpc":"2.0","id":4,"method":"getbalance"}
    ])
    .to_string();
    let v = parse(&handle_body(&node, &body).unwrap());
    let arr = v.as_array().expect("a batch answers with an array");
    // Four responses: the notification is omitted, order is preserved.
    assert_eq!(arr.len(), 4);
    assert_eq!(arr[0]["id"], 1);
    assert_eq!(arr[0]["result"], 0);
    assert_eq!(arr[1]["id"], "two");
    assert_eq!(arr[2]["id"], 3);
    assert_eq!(arr[2]["error"]["code"], super::errors::METHOD_NOT_FOUND);
    assert_eq!(arr[3]["id"], 4);
    assert_eq!(arr[3]["result"]["confirmed"], COIN);
}

#[test]
fn a_batch_of_only_notifications_returns_nothing() {
    let (node, _d) = fixture("batchnotify", 1);
    let body = json!([
        {"jsonrpc":"2.0","method":"ping"},
        {"jsonrpc":"2.0","method":"uptime"}
    ])
    .to_string();
    assert!(handle_body(&node, &body).is_none());
}

#[test]
fn malformed_json_never_panics_and_answers_parse_error() {
    let (node, _d) = fixture("malformed", 1);
    for body in [
        "",
        "{",
        "not json at all",
        "{\"jsonrpc\":}",
        "[1,2,",
        "\u{feff}{}",
        "{\"jsonrpc\":\"2.0\",\"method\":\"ping\",\"id\":1",
    ] {
        let v = parse(&handle_body(&node, body).expect("a parse error still answers"));
        assert_eq!(
            v["error"]["code"],
            super::errors::PARSE_ERROR,
            "body {body:?} should be a parse error"
        );
        assert_eq!(v["id"], Value::Null);
    }
}

#[test]
fn ill_formed_requests_are_invalid_not_parse_errors() {
    let (node, _d) = fixture("illformed", 1);
    for body in [json!([]), json!(42), json!("a string")] {
        let v = parse(&handle_body(&node, &body.to_string()).unwrap());
        assert_eq!(v["error"]["code"], super::errors::INVALID_REQUEST);
    }
    // Wrong version, missing method, bad params type — the id is still echoed.
    for body in [
        json!({"jsonrpc":"1.0","id":9,"method":"ping"}),
        json!({"jsonrpc":"2.0","id":9}),
        json!({"jsonrpc":"2.0","id":9,"method":"ping","params":3}),
        json!({"jsonrpc":"2.0","id":9,"method":5}),
    ] {
        let v = parse(&handle_body(&node, &body.to_string()).unwrap());
        assert_eq!(v["error"]["code"], super::errors::INVALID_REQUEST);
        assert_eq!(v["id"], 9);
    }
}

#[test]
fn a_batch_of_garbage_elements_answers_element_by_element() {
    let (node, _d) = fixture("batchgarbage", 1);
    let body = json!([1, {"jsonrpc":"2.0","id":2,"method":"ping"}, "x"]).to_string();
    let v = parse(&handle_body(&node, &body).unwrap());
    let arr = v.as_array().unwrap();
    assert_eq!(arr.len(), 3);
    assert_eq!(arr[0]["error"]["code"], super::errors::INVALID_REQUEST);
    assert_eq!(arr[1]["result"]["pong"], true);
    assert_eq!(arr[2]["error"]["code"], super::errors::INVALID_REQUEST);
}

#[test]
fn named_and_positional_parameters_are_equivalent() {
    let (node, _d) = fixture("named", 1);
    let by_pos = ok(&node, "getblockhash", json!([0]));
    let by_name = ok(&node, "getblockhash", json!({"height": 0}));
    assert_eq!(by_pos, by_name);
}

// ============================== methods ==============================

#[test]
fn the_method_table_and_the_dispatcher_agree() {
    let (node, _d) = fixture("table", 1);
    // Every advertised method dispatches (it may fail on params, never as unknown).
    for (name, description) in METHODS {
        assert!(!description.is_empty(), "{name} needs a description");
        let body = handle_body(&node, &req(name, json!([]))).unwrap();
        let v = parse(&body);
        if let Some(e) = v.get("error") {
            assert_ne!(
                e["code"],
                super::errors::METHOD_NOT_FOUND,
                "{name} is advertised but not dispatched"
            );
        }
    }
    // And `help` lists exactly the table, in order, without duplicates.
    let help = ok(&node, "help", json!([]));
    let listed: Vec<String> = help
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["method"].as_str().unwrap().to_string())
        .collect();
    let expected: Vec<String> = METHODS.iter().map(|(m, _)| m.to_string()).collect();
    assert_eq!(listed, expected);
    let mut sorted = expected.clone();
    sorted.sort();
    sorted.dedup();
    assert_eq!(sorted.len(), METHODS.len());
}

#[test]
fn every_read_method_returns_the_expected_shape() {
    let (node, _d) = fixture("read", 2);
    let genesis = ok(&node, "getbestblockhash", json!([]));
    assert_eq!(ok(&node, "getblockcount", json!([])), json!(0));
    assert_eq!(ok(&node, "getblockhash", json!([0])), genesis);

    let header = ok(&node, "getheader", json!([genesis.as_str().unwrap()]));
    assert_eq!(header["height"], 0);
    assert_eq!(header["status"], "active");

    let block = ok(&node, "getblock", json!([genesis.as_str().unwrap()]));
    assert_eq!(block["height"], 0);

    let d = ok(&node, "getdifficulty", json!([]));
    assert_eq!(d["height"], 0);
    assert!(d["target"].is_string());

    let ci = ok(&node, "getchaininfo", json!([]));
    assert_eq!(ci["network"], "testnet");
    assert_eq!(ci["genesishash"], genesis);
    assert_eq!(ci["maxsupply"], crate::MAX_SUPPLY_STARDUST);

    let peers = ok(&node, "getpeerinfo", json!([]));
    assert_eq!(peers.as_array().unwrap().len(), 1);

    let ni = ok(&node, "getnetworkinfo", json!([]));
    assert_eq!(ni["connections"], 1);
    assert_eq!(ni["protocols"], json!(["VFP1", "VBP1", "VTP1"]));

    let mi = ok(&node, "getmempoolinfo", json!([]));
    assert_eq!(mi["size"], 0);

    let mining = ok(&node, "getmininginfo", json!([]));
    assert_eq!(mining["nextheight"], 1);
    assert_eq!(mining["hastemplate"], false);
    assert_eq!(
        ok(&node, "getminingstatus", json!([]))["hastemplate"],
        false
    );

    let wi = ok(&node, "getwalletinfo", json!([]));
    assert_eq!(wi["keys"], 1);
    assert_eq!(wi["balance"]["confirmed"], 2 * COIN);

    let bal = ok(&node, "getbalance", json!([]));
    assert_eq!(bal["available"], 2 * COIN);

    let unspent = ok(&node, "listunspent", json!([]));
    assert_eq!(unspent.as_array().unwrap().len(), 2);
    assert_eq!(unspent[0]["spendable"], true);

    assert_eq!(ok(&node, "listtransactions", json!([])), json!([]));

    let txout = ok(&node, "gettxout", json!([hex::encode([0xA0u8; 32]), 0]));
    assert_eq!(txout["value"], COIN);
    assert_eq!(txout["mine"], true);

    // node methods
    assert_eq!(ok(&node, "ping", json!([]))["pong"], true);
    assert!(ok(&node, "uptime", json!([])).is_u64());
    let v = ok(&node, "version", json!([]));
    assert_eq!(v["ticker"], crate::TICKER);
    assert_eq!(v["rpc_version"], "2.0");
}

#[test]
fn address_validation_and_decoding() {
    let (node, _d) = fixture("addr", 1);
    let mine = addr_of(KEY).encode();
    let v = ok(&node, "validateaddress", json!([mine.clone()]));
    assert_eq!(v["isvalid"], true);
    assert_eq!(v["ismine"], true);
    assert_eq!(v["forthisnetwork"], true);

    let other = addr_of(3).encode();
    assert_eq!(
        ok(&node, "validateaddress", json!([other]))["ismine"],
        false
    );

    // A mainnet address is valid but not for this network.
    let mainnet = Address::p2pkh(AddressNetwork::Mainnet, pkh_of(4)).encode();
    let v = ok(&node, "validateaddress", json!([mainnet.clone()]));
    assert_eq!(v["isvalid"], true);
    assert_eq!(v["forthisnetwork"], false);

    // Garbage is reported as invalid rather than erroring.
    let v = ok(&node, "validateaddress", json!(["nonsense"]));
    assert_eq!(v["isvalid"], false);
    assert!(v["reason"].is_string());

    let d = ok(&node, "decodeaddress", json!([mine]));
    assert_eq!(d["pkh"], hex::encode(pkh_of(KEY)));
    assert_eq!(d["version"], 0);
    assert_eq!(d["forthisnetwork"], true);
    // `decodeaddress` inspects any *valid* address, whatever its network, and
    // says which one it is — the caller decides what to do about that.
    let foreign = ok(&node, "decodeaddress", json!([mainnet]));
    assert_eq!(foreign["network"], "mainnet");
    assert_eq!(foreign["forthisnetwork"], false);
    assert_eq!(foreign["ismine"], false);
    // An address that cannot be decoded at all *is* an error (unlike
    // `validateaddress`, which reports invalidity as a result).
    err(
        &node,
        "decodeaddress",
        json!(["nonsense"]),
        super::errors::INVALID_ADDRESS,
    );
    let typo = {
        let mut c: Vec<char> = addr_of(KEY).encode().chars().collect();
        let last = c.len() - 1;
        c[last] = if c[last] == 'q' { 'p' } else { 'q' };
        c.into_iter().collect::<String>()
    };
    err(
        &node,
        "decodeaddress",
        json!([typo]),
        super::errors::INVALID_ADDRESS,
    );
}

#[test]
fn wallet_key_methods_create_and_import() {
    let (node, _d) = fixture("keys", 1);
    let a = ok(&node, "getnewaddress", json!(["label"]));
    assert!(a["address"].is_string());
    assert_eq!(ok(&node, "getwalletinfo", json!([]))["keys"], 2);

    let b = ok(
        &node,
        "importprivkey",
        json!([hex::encode([5u8; 32]), "imported"]),
    );
    assert_eq!(b["pkh"], hex::encode(pkh_of(5)));

    let pubkey = ed25519_dalek::SigningKey::from_bytes(&[6u8; 32])
        .verifying_key()
        .to_bytes();
    let c = ok(&node, "importpubkey", json!([hex::encode(pubkey)]));
    assert_eq!(c["pkh"], hex::encode(pkh_of(6)));

    let d = ok(&node, "importaddress", json!([addr_of(7).encode()]));
    assert_eq!(d["watchonly"], true);
    assert_eq!(ok(&node, "getwalletinfo", json!([]))["keys"], 5);
    assert_eq!(ok(&node, "getwalletinfo", json!([]))["spendablekeys"], 3);
}

#[test]
fn sendtoaddress_creates_signs_and_admits_a_payment() {
    let (node, _d) = fixture("send", 2);
    let before = ok(&node, "getbalance", json!([]));
    let sent = ok(
        &node,
        "sendtoaddress",
        json!([addr_of(3).encode(), 500_000]),
    );
    assert!(sent["txid"].is_string());
    assert!(sent["fee"].as_u64().unwrap() > 0);

    // It is in the mempool, and the wallet shows it as in flight.
    assert_eq!(ok(&node, "getmempoolinfo", json!([]))["size"], 1);
    let after = ok(&node, "getbalance", json!([]));
    assert!(after["pendingoutgoing"].as_u64().unwrap() > 0);
    assert_eq!(after["confirmed"], before["confirmed"]);

    // The raw transaction is retrievable from the mempool.
    let raw = ok(
        &node,
        "getrawtransaction",
        json!([sent["txid"].as_str().unwrap(), true]),
    );
    assert_eq!(raw["inmempool"], true);
    assert_eq!(raw["confirmations"], 0);

    // Mine it: it confirms and the history records it.
    mine_via_rpc(&node);
    let raw = ok(
        &node,
        "getrawtransaction",
        json!([sent["txid"].as_str().unwrap(), true]),
    );
    assert_eq!(raw["confirmations"], 1);
    let history = ok(&node, "listtransactions", json!([]));
    assert!(!history.as_array().unwrap().is_empty());
    assert_eq!(ok(&node, "getmempoolinfo", json!([]))["size"], 0);
}

#[test]
fn raw_transaction_create_sign_and_send_round_trip() {
    let (node, _d) = fixture("raw", 2);
    let created = ok(
        &node,
        "createrawtransaction",
        json!([
            [{"txid": hex::encode([0xA0u8; 32]), "vout": 0}],
            [{"address": addr_of(3).encode(), "amount": 900_000}]
        ]),
    );
    let unsigned = created["hex"].as_str().unwrap().to_string();

    let signed = ok(&node, "signrawtransaction", json!([unsigned]));
    assert_eq!(signed["complete"], true);
    assert_eq!(signed["fee"], COIN - 900_000);
    // Signing does not change the identity.
    assert_eq!(signed["txid"], created["txid"]);

    let sent = ok(
        &node,
        "sendrawtransaction",
        json!([signed["hex"].as_str().unwrap()]),
    );
    assert_eq!(sent["txid"], created["txid"]);
    assert_eq!(ok(&node, "getmempoolinfo", json!([]))["size"], 1);
}

#[test]
fn mining_template_and_block_submission() {
    let (node, _d) = fixture("mine", 1);
    let t = ok(&node, "getblocktemplate", json!([T0 + 600]));
    assert_eq!(t["height"], 1);
    assert_eq!(
        t["previousblockhash"],
        ok(&node, "getbestblockhash", json!([]))
    );
    assert_eq!(t["headerhex"].as_str().unwrap().len(), 184); // 92 bytes of hex
    assert_eq!(t["stats"]["transactions"], 0);

    // The template is now cached and reported as fresh.
    let status = ok(&node, "getminingstatus", json!([]));
    assert_eq!(status["hastemplate"], true);
    assert_eq!(status["stale"], false);

    let out = mine_via_rpc(&node);
    assert_eq!(out["accepted"], true);
    assert_eq!(out["outcome"], "extended");
    assert_eq!(out["height"], 1);
    assert_eq!(ok(&node, "getblockcount", json!([])), json!(1));
    assert_eq!(out["hash"], ok(&node, "getbestblockhash", json!([])));

    // The wallet saw the coinbase (immature) and the template cache was cleared.
    let b = ok(&node, "getbalance", json!([]));
    assert!(b["immature"].as_u64().unwrap() > 0);
    assert_eq!(
        ok(&node, "getminingstatus", json!([]))["hastemplate"],
        false
    );
}

#[test]
fn rescan_rebuilds_wallet_state() {
    let (node, _d) = fixture("rescan", 1);
    mine_via_rpc(&node);
    mine_via_rpc(&node);
    let r = ok(&node, "rescanblockchain", json!([]));
    assert_eq!(r["height"], 2);
    // Two coinbases were found by replaying bodies.
    assert_eq!(r["coins"], 2);
    assert_eq!(r["transactions"], 2);
}

#[test]
fn restart_reopens_the_same_chain_and_wallet() {
    let dir = tmpdir("restart");
    let (height, address, balance) = {
        let node = share(node_in(&dir, 1));
        mine_via_rpc(&node);
        let a = ok(&node, "getnewaddress", json!(["persisted"]));
        (
            ok(&node, "getblockcount", json!([])),
            a["address"].as_str().unwrap().to_string(),
            ok(&node, "getbalance", json!([])),
        )
        // The node — and its chain and wallet locks — is dropped here.
    };
    // A fresh process would do exactly this.
    let reopened = share(node_in(&dir, 1));
    assert_eq!(ok(&reopened, "getblockcount", json!([])), height);
    let info = ok(&reopened, "getwalletinfo", json!([]));
    assert_eq!(info["keys"], 2, "the generated key survived the restart");
    let v = ok(&reopened, "validateaddress", json!([address]));
    assert_eq!(v["ismine"], true);
    // Balances are re-derived from the chain, and agree with before the restart.
    assert_eq!(
        ok(&reopened, "getbalance", json!([]))["confirmed"],
        balance["confirmed"]
    );
}

// ============================== negative ==============================

#[test]
fn unknown_methods_and_invalid_parameters_are_typed() {
    let (node, _d) = fixture("neg", 1);
    err(
        &node,
        "nosuchmethod",
        json!([]),
        super::errors::METHOD_NOT_FOUND,
    );
    err(
        &node,
        "getblockhash",
        json!([]),
        super::errors::INVALID_PARAMS,
    );
    err(
        &node,
        "getblockhash",
        json!(["not a number"]),
        super::errors::INVALID_PARAMS,
    );
    err(
        &node,
        "getblockhash",
        json!([-1]),
        super::errors::INVALID_PARAMS,
    );
    err(
        &node,
        "getheader",
        json!(["zz"]),
        super::errors::INVALID_PARAMS,
    );
    err(
        &node,
        "getheader",
        json!([hex::encode([1u8; 4])]),
        super::errors::INVALID_PARAMS,
    );
    err(
        &node,
        "gettxout",
        json!([hex::encode([1u8; 32])]),
        super::errors::INVALID_PARAMS,
    );
    err(
        &node,
        "sendtoaddress",
        json!([addr_of(3).encode()]),
        super::errors::INVALID_PARAMS,
    );
    err(
        &node,
        "importprivkey",
        json!(["not hex"]),
        super::errors::INVALID_PARAMS,
    );
    err(
        &node,
        "createrawtransaction",
        json!([[], []]),
        super::errors::INVALID_PARAMS,
    );
}

#[test]
fn missing_objects_are_not_found() {
    let (node, _d) = fixture("notfound", 1);
    err(&node, "getblockhash", json!([99]), super::errors::NOT_FOUND);
    err(
        &node,
        "getheader",
        json!([hex::encode([9u8; 32])]),
        super::errors::NOT_FOUND,
    );
    err(
        &node,
        "getblock",
        json!([hex::encode([9u8; 32])]),
        super::errors::NOT_FOUND,
    );
    err(
        &node,
        "gettxout",
        json!([hex::encode([9u8; 32]), 0]),
        super::errors::NOT_FOUND,
    );
    err(
        &node,
        "getrawtransaction",
        json!([hex::encode([9u8; 32])]),
        super::errors::NOT_FOUND,
    );
}

#[test]
fn a_locked_wallet_refuses_to_spend() {
    let (node, _d) = fixture("locked", 2);
    node.lock().unwrap().wallet.lock();
    err(
        &node,
        "sendtoaddress",
        json!([addr_of(3).encode(), 100_000]),
        super::errors::WALLET_LOCKED,
    );
    // Reading still works while locked.
    assert_eq!(ok(&node, "getbalance", json!([]))["confirmed"], 2 * COIN);
    node.lock().unwrap().wallet.unlock();
    assert!(
        ok(
            &node,
            "sendtoaddress",
            json!([addr_of(3).encode(), 100_000])
        )["txid"]
            .is_string()
    );
}

#[test]
fn insufficient_and_immature_funds_are_distinguished() {
    let (node, _d) = fixture("funds", 1);
    let e = err(
        &node,
        "sendtoaddress",
        json!([addr_of(3).encode(), 50 * COIN]),
        super::errors::INSUFFICIENT_FUNDS,
    );
    assert!(
        e["message"]
            .as_str()
            .unwrap()
            .contains("insufficient funds")
    );

    // A fresh coinbase is immature, and that is reported distinctly.
    let (node2, _d2) = fixture("funds2", 0);
    mine_via_rpc(&node2);
    err(
        &node2,
        "sendtoaddress",
        json!([addr_of(3).encode(), 1_000]),
        super::errors::IMMATURE_FUNDS,
    );
}

#[test]
fn a_dust_output_and_a_low_fee_are_refused() {
    let (node, _d) = fixture("dust", 1);
    err(
        &node,
        "sendtoaddress",
        json!([addr_of(3).encode(), 0]),
        super::errors::DUST_OUTPUT,
    );
    err(
        &node,
        "sendtoaddress",
        json!([addr_of(3).encode(), 100_000, 0]),
        super::errors::FEE_TOO_LOW,
    );
}

#[test]
fn an_invalid_transaction_is_rejected_by_the_mempool_not_the_rpc() {
    let (node, _d) = fixture("badtx", 1);
    // Undecodable bytes.
    err(
        &node,
        "sendrawtransaction",
        json!([hex::encode([0xFFu8; 10])]),
        super::errors::INVALID_TRANSACTION,
    );
    // Structurally fine, but the signature is wrong: the *mempool* refuses it.
    let created = ok(
        &node,
        "createrawtransaction",
        json!([
            [{"txid": hex::encode([0xA0u8; 32]), "vout": 0}],
            [{"address": addr_of(3).encode(), "amount": 900_000}]
        ]),
    );
    let signed = ok(
        &node,
        "signrawtransaction",
        json!([created["hex"].as_str().unwrap()]),
    );
    let mut bytes = hex::decode(signed["hex"].as_str().unwrap()).unwrap();
    let n = bytes.len();
    bytes[n - 100] ^= 0x01; // corrupt a signature byte
    let e = err(
        &node,
        "sendrawtransaction",
        json!([hex::encode(&bytes)]),
        super::errors::MEMPOOL_REJECTED,
    );
    assert!(
        e["message"]
            .as_str()
            .unwrap()
            .contains("rejected by mempool")
    );
    assert_eq!(ok(&node, "getmempoolinfo", json!([]))["size"], 0);
}

#[test]
fn signing_an_input_the_wallet_does_not_own_is_refused() {
    let (node, _d) = fixture("foreign", 1);
    let created = ok(
        &node,
        "createrawtransaction",
        json!([
            [{"txid": hex::encode([0xE0u8; 32]), "vout": 0, "pubkey": hex::encode([2u8; 32])}],
            [{"address": addr_of(3).encode(), "amount": 10}]
        ]),
    );
    err(
        &node,
        "signrawtransaction",
        json!([created["hex"].as_str().unwrap()]),
        super::errors::WALLET_ERROR,
    );
}

#[test]
fn an_invalid_block_and_a_stale_template_are_distinguished() {
    let (node, _d) = fixture("badblock", 1);
    // Undecodable header.
    err(
        &node,
        "submitblock",
        json!([hex::encode([0u8; 10]), hex::encode([0u8; 4])]),
        super::errors::INVALID_PARAMS,
    );
    // A well-formed header that does not build on the tip is stale.
    let t = ok(&node, "getblocktemplate", json!([T0 + 600]));
    let template = { node.lock().unwrap().template.clone().unwrap() };
    let stop = AtomicBool::new(false);
    let mined = mine_template(&template, 0, HASH_BUDGET, &stop).unwrap();
    let mut stale_header = mined.header;
    stale_header.prev_hash = [0x7Eu8; 32];
    let e = err(
        &node,
        "submitblock",
        json!([
            hex::encode(stale_header.serialize()),
            hex::encode(mined.body.serialize())
        ]),
        super::errors::STALE_TEMPLATE,
    );
    assert!(e["message"].as_str().unwrap().contains("active tip"));

    // A body that does not match the header's merkle root is an invalid block.
    let other_body = crate::block_body::BlockBody {
        transactions: vec![crate::block_body::Transaction::new_coinbase(
            1,
            [0u8; 24],
            vec![crate::block_body::TxOutput {
                amount: 1,
                output_type: 0,
                pkh: pkh_of(KEY),
            }],
        )],
    };
    err(
        &node,
        "submitblock",
        json!([
            hex::encode(mined.serialized_header),
            hex::encode(other_body.serialize())
        ]),
        super::errors::INVALID_BLOCK,
    );
    // None of that moved the chain.
    assert_eq!(ok(&node, "getblockcount", json!([])), json!(0));
    assert_eq!(t["height"], 1);
}

#[test]
fn errors_never_leak_internal_paths_or_secrets() {
    let dir = tmpdir("leak");
    let node = share(node_in(&dir, 1));
    let secret_hex = hex::encode([KEY; 32]);
    let dir_text = dir.display().to_string();

    let mut rendered = String::new();
    for (method, params) in [
        ("getblockhash", json!([9999])),
        ("getheader", json!([hex::encode([9u8; 32])])),
        ("sendtoaddress", json!([addr_of(3).encode(), 99 * COIN])),
        ("sendrawtransaction", json!([hex::encode([0xFFu8; 8])])),
        (
            "submitblock",
            json!([hex::encode([1u8; 92]), hex::encode([0u8; 4])]),
        ),
        ("importprivkey", json!([secret_hex.clone()])),
        ("nosuchmethod", json!([])),
        ("rescanblockchain", json!([])),
    ] {
        rendered.push_str(&handle_body(&node, &req(method, params)).unwrap_or_default());
    }
    // A wallet dump must not carry the key either.
    rendered.push_str(&handle_body(&node, &req("getwalletinfo", json!([]))).unwrap());
    rendered.push_str(&handle_body(&node, &req("listunspent", json!([]))).unwrap());

    assert!(
        !rendered.contains(&secret_hex),
        "a private key reached an RPC response"
    );
    assert!(
        !rendered.contains(&dir_text),
        "an internal path reached an RPC response"
    );
    for fragment in [
        "\\Temp\\",
        "/tmp/",
        "wallet.vwlt",
        "econ-state.dat",
        ".vfcs",
    ] {
        assert!(
            !rendered.contains(fragment),
            "internal detail {fragment:?} reached an RPC response"
        );
    }
}

// ============================== concurrency & HTTP ==============================

#[test]
fn the_http_server_answers_single_and_batch_requests() {
    let (node, _d) = fixture("http", 1);
    // A credential is configured and presented, because this test is about HTTP
    // framing and not about authorization: the batch below asks for `getbalance`,
    // which M-14 gates. The refusal path has its own tests.
    let server = RpcServer::bind_with_policy(
        Arc::clone(&node),
        "127.0.0.1:0",
        2,
        super::policy::AccessPolicy::default(),
        Some(TEST_TOKEN.to_string()),
    )
    .unwrap();
    let addr = server.addr();

    let (status, body) = post(&addr, &req("getblockcount", json!([])));
    assert_eq!(status, 200);
    assert_eq!(parse(&body)["result"], 0);

    let batch = json!([
        {"jsonrpc":"2.0","id":1,"method":"ping"},
        {"jsonrpc":"2.0","id":2,"method":"getbalance"}
    ])
    .to_string();
    let (status, body) = post_as(&addr, &batch, Some(TEST_TOKEN));
    assert_eq!(status, 200);
    assert_eq!(parse(&body).as_array().unwrap().len(), 2);

    // A notification gets 204 No Content, not an empty JSON object.
    let (status, body) = post(&addr, &json!({"jsonrpc":"2.0","method":"ping"}).to_string());
    assert_eq!(status, 204);
    assert!(body.is_empty());

    // Malformed JSON over the wire is answered, not dropped.
    let (status, body) = post(&addr, "{not json");
    assert_eq!(status, 200);
    assert_eq!(parse(&body)["error"]["code"], super::errors::PARSE_ERROR);

    server.shutdown();
}

#[test]
fn many_concurrent_clients_are_served_consistently() {
    let (node, _d) = fixture("concurrent", 4);
    // Credentialled for the same reason: `getbalance` is in the rotation.
    let server = RpcServer::bind_with_policy(
        Arc::clone(&node),
        "127.0.0.1:0",
        4,
        super::policy::AccessPolicy::default(),
        Some(TEST_TOKEN.to_string()),
    )
    .unwrap();
    let addr = server.addr();

    let failures = Arc::new(Mutex::new(Vec::<String>::new()));
    let mut threads = Vec::new();
    for t in 0..6 {
        let failures = Arc::clone(&failures);
        threads.push(std::thread::spawn(move || {
            for i in 0..10 {
                let method = match (t + i) % 4 {
                    0 => "getblockcount",
                    1 => "getbalance",
                    2 => "getmempoolinfo",
                    _ => "getchaininfo",
                };
                let (status, body) = post_as(&addr, &req(method, json!([])), Some(TEST_TOKEN));
                let v: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
                if status != 200 || v.get("error").is_some() {
                    failures
                        .lock()
                        .unwrap()
                        .push(format!("{method}: {status} {body}"));
                }
            }
        }));
    }
    for t in threads {
        t.join().unwrap();
    }
    let failed = failures.lock().unwrap().clone();
    assert!(failed.is_empty(), "{failed:?}");

    // Concurrent *writes* leave a consistent wallet: every generated address is
    // distinct and all of them are present at the end.
    let mut writers = Vec::new();
    for _ in 0..4 {
        writers.push(std::thread::spawn(move || {
            let mut got = Vec::new();
            for _ in 0..3 {
                let (_, body) =
                    post_as(&addr, &req("getnewaddress", json!([""])), Some(TEST_TOKEN));
                got.push(
                    parse(&body)["result"]["address"]
                        .as_str()
                        .unwrap()
                        .to_string(),
                );
            }
            got
        }));
    }
    let mut all: Vec<String> = writers
        .into_iter()
        .flat_map(|w| w.join().unwrap())
        .collect();
    let total = all.len();
    all.sort();
    all.dedup();
    assert_eq!(
        all.len(),
        total,
        "concurrent key generation must not collide"
    );
    let keys = ok(&node, "getwalletinfo", json!([]))["keys"]
        .as_u64()
        .unwrap();
    assert_eq!(keys, 1 + total as u64, "every concurrent write survived");

    server.shutdown();
}

#[test]
fn stop_requests_an_orderly_shutdown() {
    let (node, _d) = fixture("stop", 1);
    // `stop` is Admin class. Before M-14 any process that could reach the socket
    // could end the node; now it needs a credential, so this test supplies one.
    let server = RpcServer::bind_with_policy(
        Arc::clone(&node),
        "127.0.0.1:0",
        2,
        super::policy::AccessPolicy::default(),
        Some(TEST_TOKEN.to_string()),
    )
    .unwrap();
    let addr = server.addr();
    let (status, body) = post_as(&addr, &req("stop", json!([])), Some(TEST_TOKEN));
    assert_eq!(status, 200);
    assert_eq!(parse(&body)["result"]["stopping"], true);
    assert!(node.lock().unwrap().is_stopping());
    server.shutdown();
}

// ============================== determinism ==============================

#[test]
fn identical_requests_produce_byte_identical_responses() {
    let (node, _d) = fixture("determinism", 3);
    for method in [
        "getblockcount",
        "getbestblockhash",
        "getchaininfo",
        "getbalance",
        "listunspent",
        "getmempoolinfo",
        "getdifficulty",
        "getnetworkinfo",
        "help",
    ] {
        let a = handle_body(&node, &req(method, json!([]))).unwrap();
        let b = handle_body(&node, &req(method, json!([]))).unwrap();
        assert_eq!(a, b, "{method} is not deterministic");
    }
    // A template built for the same clock is byte-identical too.
    let a = handle_body(&node, &req("getblocktemplate", json!([T0 + 600]))).unwrap();
    let b = handle_body(&node, &req("getblocktemplate", json!([T0 + 600]))).unwrap();
    assert_eq!(a, b);
}

#[test]
fn response_object_keys_are_emitted_in_sorted_order() {
    let (node, _d) = fixture("keyorder", 1);
    let body = handle_body(&node, &req("getchaininfo", json!([]))).unwrap();
    // serde_json's default map is ordered, so the wire form is stable across runs.
    let start = body.find("\"result\"").unwrap();
    let result = &body[start..];
    let a = result.find("\"chainid\"").unwrap();
    let b = result.find("\"genesishash\"").unwrap();
    let c = result.find("\"network\"").unwrap();
    assert!(a < b && b < c, "keys are not in sorted order: {result}");
}

// ============================== regression ==============================

#[test]
fn regression_the_rpc_never_bypasses_mempool_admission() {
    let (node, _d) = fixture("admission", 1);
    // A double submission: the first is admitted, the second is refused with the
    // mempool's own verdict — the RPC adds no judgement of its own.
    let first = ok(
        &node,
        "sendtoaddress",
        json!([addr_of(3).encode(), 100_000]),
    );
    assert!(first["txid"].is_string());
    let e = err(
        &node,
        "sendrawtransaction",
        json!([first["hex"].as_str().unwrap()]),
        super::errors::MEMPOOL_REJECTED,
    );
    assert!(
        e["message"]
            .as_str()
            .unwrap()
            .contains("already in mempool")
    );
    assert_eq!(ok(&node, "getmempoolinfo", json!([]))["size"], 1);
}

#[test]
fn regression_rpc_results_match_the_underlying_apis() {
    let (node, _d) = fixture("match", 3);
    let guard = node.lock().unwrap();
    let chain_height = guard.chain.economic_tip().height;
    let chain_hash = hex::encode(guard.chain.economic_tip().hash);
    let balance = guard.wallet.balance();
    let stats = guard.mempool.stats();
    let coins = guard.wallet.confirmed_coins().len();
    drop(guard);

    assert_eq!(ok(&node, "getblockcount", json!([])), json!(chain_height));
    assert_eq!(ok(&node, "getbestblockhash", json!([])), json!(chain_hash));
    let b = ok(&node, "getbalance", json!([]));
    assert_eq!(b["confirmed"], balance.confirmed);
    assert_eq!(b["available"], balance.available);
    assert_eq!(b["immature"], balance.immature);
    assert_eq!(
        ok(&node, "getmempoolinfo", json!([]))["size"],
        stats.tx_count
    );
    assert_eq!(
        ok(&node, "listunspent", json!([]))
            .as_array()
            .unwrap()
            .len(),
        coins
    );
}

#[test]
fn regression_a_template_from_rpc_equals_a_template_from_the_builder() {
    let (node, _d) = fixture("tmplmatch", 2);
    let via_rpc = ok(&node, "getblocktemplate", json!([T0 + 600]));
    let guard = node.lock().unwrap();
    let direct = guard
        .builder
        .build(&guard.chain, &guard.mempool, T0 + 600)
        .unwrap();
    assert_eq!(via_rpc["height"], direct.height);
    assert_eq!(via_rpc["merkleroot"], hex::encode(direct.merkle_root));
    assert_eq!(via_rpc["curtime"], direct.timestamp);
    assert_eq!(via_rpc["nbits"], format!("{:08x}", direct.nbits));
    assert_eq!(via_rpc["bodyhex"], hex::encode(direct.body.serialize()));
    assert_eq!(via_rpc["coinbasevalue"], direct.stats.coinbase_amount);
}

#[test]
fn regression_read_methods_do_not_mutate_state() {
    let (node, _d) = fixture("readonly", 3);
    let before = {
        let g = node.lock().unwrap();
        (
            g.chain.economic_tip(),
            g.chain.utxo_set().commitment(),
            g.mempool.stats(),
            g.wallet.balance(),
            g.wallet.keyring().len(),
        )
    };
    for method in [
        "getblockcount",
        "getbestblockhash",
        "getchaininfo",
        "getdifficulty",
        "getmempoolinfo",
        "getmininginfo",
        "getminingstatus",
        "getwalletinfo",
        "getbalance",
        "listunspent",
        "listtransactions",
        "getpeerinfo",
        "getnetworkinfo",
        "help",
        "ping",
        "version",
    ] {
        let _ = handle_body(&node, &req(method, json!([])));
    }
    let after = {
        let g = node.lock().unwrap();
        (
            g.chain.economic_tip(),
            g.chain.utxo_set().commitment(),
            g.mempool.stats(),
            g.wallet.balance(),
            g.wallet.keyring().len(),
        )
    };
    assert_eq!(before, after, "a read method mutated node state");
}

#[test]
fn regression_consensus_and_serialization_constants_are_unchanged() {
    assert_eq!(crate::header::HEADER_LEN, 92);
    assert_eq!(crate::block_body::MAX_BLOCK_BODY_BYTES, 1_000_000);
    assert_eq!(crate::econ_block::COINBASE_MATURITY, 100);
    assert_eq!(crate::utxo::MIN_OUTPUT_STARDUST, 1);
    assert_eq!(crate::block_body::TX_VERSION, 1);
    // The wire codes are part of the public API and must stay put.
    assert_eq!(super::errors::PARSE_ERROR, -32700);
    assert_eq!(super::errors::INVALID_REQUEST, -32600);
    assert_eq!(super::errors::METHOD_NOT_FOUND, -32601);
    assert_eq!(super::errors::INVALID_PARAMS, -32602);
    assert_eq!(super::errors::INTERNAL_ERROR, -32603);
    assert_eq!(super::errors::MEMPOOL_REJECTED, -26);
    assert_eq!(super::errors::INVALID_BLOCK, -27);
    assert_eq!(super::errors::STALE_TEMPLATE, -28);
}

#[test]
fn regression_a_submitted_block_goes_through_the_normal_connect_path() {
    let (node, _d) = fixture("connectpath", 1);
    let before = {
        let g = node.lock().unwrap();
        g.chain.utxo_set().commitment()
    };
    mine_via_rpc(&node);
    let g = node.lock().unwrap();
    // The chain advanced and its own replay check still passes — the block was
    // validated by the same code a network block goes through.
    assert_eq!(g.chain.economic_tip().height, 1);
    assert_ne!(g.chain.utxo_set().commitment(), before);
    g.chain.verify_replay().expect("replay must still hold");
    assert_eq!(g.chain.persisted_body_count(), 1);
}

// ============================== unit ==============================

#[test]
fn params_accessors_are_typed_and_never_panic() {
    let p = Params::new(json!([1, "two", true]));
    assert_eq!(p.u64(0, "a").unwrap(), 1);
    assert_eq!(p.string(1, "b").unwrap(), "two");
    assert_eq!(p.opt_bool(2, "c").unwrap(), Some(true));
    assert!(p.string(0, "a").is_err());
    assert!(p.u64(9, "z").is_err());
    assert_eq!(p.opt_u64(9, "z").unwrap(), None);

    let named = Params::new(json!({"height": 5, "flag": false}));
    assert_eq!(named.u64(0, "height").unwrap(), 5);
    assert_eq!(named.opt_bool(1, "flag").unwrap(), Some(false));
    assert!(named.u64(0, "missing").is_err());

    assert!(Params::none().is_empty());
    assert!(Params::new(json!([])).is_empty());
    // Hex helpers bound their input.
    let blob = Params::new(json!(["00ff"]));
    assert_eq!(blob.hex_blob(0, "h", 8).unwrap(), vec![0x00, 0xff]);
    assert!(blob.hex_blob(0, "h", 1).is_err());
    assert!(Params::new(json!(["zz"])).hex_blob(0, "h", 8).is_err());
}

#[test]
fn parse_incoming_classifies_every_body_shape() {
    use super::types::Incoming;
    assert!(matches!(parse_incoming("nope"), Incoming::ParseError));
    assert!(matches!(parse_incoming("[]"), Incoming::InvalidRequest));
    assert!(matches!(parse_incoming("7"), Incoming::InvalidRequest));
    assert!(matches!(
        parse_incoming("{\"jsonrpc\":\"2.0\",\"method\":\"ping\",\"id\":1}"),
        Incoming::Single(Ok(_))
    ));
    assert!(matches!(
        parse_incoming("[{\"jsonrpc\":\"2.0\",\"method\":\"ping\"}]"),
        Incoming::Batch(_)
    ));
}

#[test]
fn call_dispatches_without_a_lock() {
    // `call` is the lock-free half of dispatch, so a method can be exercised
    // directly against a context.
    let dir = tmpdir("direct");
    let mut n = node_in(&dir, 1);
    let v = call(&mut n, "getblockcount", &Params::none()).unwrap();
    assert_eq!(v, json!(0));
    let e = call(&mut n, "nope", &Params::none()).unwrap_err();
    assert_eq!(e.code, super::errors::METHOD_NOT_FOUND);
}

// ==========================================================================
// CYCLE-8 D-1 and D-3: the proof-of-work identity, published
// ==========================================================================
//
// What these establish is narrow and worth stating: that the three responses
// AGREE, and that what they publish is what this node actually hashes under.
// A test that compared a response against a constant written here would prove
// only that two files contain the same number. Each assertion below compares a
// response against the chain's own accessor, which is the value the digest is
// computed with.

/// The fixture's parameters are deliberately cheap (64 KiB, 256 iterations) --
/// nothing like mainnet's 16 MiB and 524,288. That is the point: the published
/// values must come from the chain, so a fixture whose parameters are nowhere
/// near the real ones is the strongest form of this test.
#[test]
fn c8_d1_mining_info_publishes_the_pow_identity_from_the_chain() {
    let dir = tmpdir("c8d1mining");
    let node = share(node_in(&dir, 1));
    let expected = {
        let g = node.lock().unwrap();
        (
            g.chain.pow_params().scratchpad_bytes,
            g.chain.pow_params().iterations,
            format!("{:08x}", g.chain.network_magic()),
        )
    };
    let v = ok(&node, "getmininginfo", json!([]));
    let p = &v["powparams"];
    assert_eq!(p["scratchpadbytes"], json!(expected.0));
    assert_eq!(p["iterations"], json!(expected.1));
    assert_eq!(p["networkmagic"], json!(expected.2));
    // The fixture is not mainnet, so a hard-coded mainnet value would fail.
    assert_eq!(p["scratchpadbytes"], json!(64 * 1024));
    assert_ne!(p["scratchpadbytes"], json!(16 * 1024 * 1024));
}

#[test]
fn c8_d1_block_template_publishes_the_same_identity_and_the_nonce_offset() {
    let dir = tmpdir("c8d1template");
    let node = share(node_in(&dir, 1));
    let mining = ok(&node, "getmininginfo", json!([]));
    let template = ok(&node, "getblocktemplate", json!([T0 + 600]));
    // The two must agree. Two sources of the same truth is how a miner ends
    // up hashing under one set of parameters and submitting against another.
    assert_eq!(template["powparams"], mining["powparams"]);
    // The published offset must be where the nonce really is: write a nonce
    // into the published header bytes at the published offset and the result
    // must equal the header the node itself serializes with that nonce.
    let offset = template["noncebyteoffset"].as_u64().unwrap() as usize;
    let mut bytes = hex::decode(template["headerhex"].as_str().unwrap()).unwrap();
    let nonce: u64 = 0x0123_4567_89ab_cdef;
    bytes[offset..offset + 8].copy_from_slice(&nonce.to_le_bytes());
    let from_node = {
        let g = node.lock().unwrap();
        let t = g.template.as_ref().expect("getblocktemplate caches it");
        t.header_with_nonce(nonce).serialize()
    };
    assert_eq!(
        bytes, from_node,
        "the published nonce offset does not match the header layout"
    );
}

#[test]
fn c8_d3_chain_and_network_info_name_the_address_network_honestly() {
    let dir = tmpdir("c8d3names");
    let node = share(node_in(&dir, 1));
    let chain = ok(&node, "getchaininfo", json!([]));
    let net = ok(&node, "getnetworkinfo", json!([]));
    // `network` is unchanged, so nothing that reads it breaks.
    assert_eq!(chain["network"], json!(NET.name()));
    assert_eq!(net["network"], json!(NET.name()));
    // ...and it now has a correctly named twin, on both methods.
    assert_eq!(chain["addressnetwork"], json!(NET.name()));
    assert_eq!(net["addressnetwork"], json!(NET.name()));
    // The unambiguous discriminators agree across the two methods and come
    // from the chain, not from a constant written here.
    let magic = {
        let g = node.lock().unwrap();
        format!("{:08x}", g.chain.network_magic())
    };
    assert_eq!(chain["networkmagic"], json!(magic));
    assert_eq!(net["networkmagic"], json!(magic));
    assert_eq!(chain["chainid"], net["chainid"]);
    // And the whole point: the address-network name is NOT the discriminator.
    // On the real private testnet these differ ("testnet" vs "564c5450"); here
    // the fixture magic is "TEST", which is equally not the address network.
    assert_ne!(chain["network"], chain["networkmagic"]);
}

// ============================== M-14 over a real socket ==============================
//
// The module tests in `policy_tests.rs` prove the decision. These prove it is
// WIRED: that the production entry point actually consults it. A control that
// exists and is not called closes nothing, and the difference is only visible
// from outside the process.

/// Bind the way a shipped node does today: no credential configured.
fn bind_default(node: &SharedNode) -> RpcServer {
    RpcServer::bind(Arc::clone(node), "127.0.0.1:0", 2).unwrap()
}

/// Bind with a credential configured.
fn bind_tokened(node: &SharedNode) -> RpcServer {
    RpcServer::bind_with_policy(
        Arc::clone(node),
        "127.0.0.1:0",
        2,
        super::policy::AccessPolicy::default(),
        Some(TEST_TOKEN.to_string()),
    )
    .unwrap()
}

#[test]
fn m14_an_unauthenticated_caller_cannot_spend_over_the_socket() {
    let (node, _d) = fixture("m14-send", 1);
    let server = bind_default(&node);
    let (status, body) = post(
        &server.addr(),
        &req(
            "sendtoaddress",
            json!(["tvltr1qqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq", 1]),
        ),
    );
    // A policy refusal is a JSON-RPC error with HTTP 200, not an invented status.
    assert_eq!(status, 200);
    let v = parse(&body);
    assert_eq!(
        v["error"]["code"], -40,
        "expected NoCredentialConfigured: {body}"
    );
    assert!(v["result"].is_null());
    server.shutdown();
}

#[test]
fn m14_an_unauthenticated_caller_cannot_stop_the_node_over_the_socket() {
    // This is the exact exposure the finding named: before M-14 any process
    // that could reach the socket could end the node.
    let (node, _d) = fixture("m14-stop", 1);
    let server = bind_default(&node);
    let (status, body) = post(&server.addr(), &req("stop", json!([])));
    assert_eq!(status, 200);
    assert_eq!(parse(&body)["error"]["code"], -40, "{body}");
    assert!(
        !node.lock().unwrap().is_stopping(),
        "the node began stopping despite refusing the request"
    );
    server.shutdown();
}

#[test]
fn m14_an_unauthenticated_caller_cannot_read_the_wallet_over_the_socket() {
    let (node, _d) = fixture("m14-read", 1);
    let server = bind_default(&node);
    for m in [
        "getbalance",
        "listunspent",
        "getwalletinfo",
        "listtransactions",
    ] {
        let (status, body) = post(&server.addr(), &req(m, json!([])));
        assert_eq!(status, 200, "{m}");
        assert_eq!(parse(&body)["error"]["code"], -40, "{m} answered: {body}");
    }
    server.shutdown();
}

#[test]
fn m14_address_inspection_does_not_answer_ismine_to_a_stranger() {
    // `validateaddress` returns `"ismine"`, so answering it unauthenticated is an
    // operator-identification oracle a caller could iterate over addresses.
    let (node, _d) = fixture("m14-ismine", 1);
    let server = bind_default(&node);
    let addr_text = ok(&node, "getnewaddress", json!([""]))["address"]
        .as_str()
        .unwrap()
        .to_string();
    let (status, body) = post(&server.addr(), &req("validateaddress", json!([addr_text])));
    assert_eq!(status, 200);
    assert_eq!(parse(&body)["error"]["code"], -40, "{body}");
    assert!(
        !body.contains("ismine"),
        "the refusal leaked the field it was protecting"
    );
    server.shutdown();
}

#[test]
fn m14_public_chain_data_is_still_served_to_a_stranger() {
    // The positive control. Without it this suite would pass on a node that
    // refuses everything, which is not a working service.
    let (node, _d) = fixture("m14-public", 1);
    let server = bind_default(&node);
    for m in [
        "getblockcount",
        "ping",
        "version",
        "getmempoolinfo",
        "getnetworkinfo",
    ] {
        let (status, body) = post(&server.addr(), &req(m, json!([])));
        assert_eq!(status, 200, "{m}");
        let v = parse(&body);
        assert!(v["error"].is_null(), "{m} was gated: {body}");
    }
    server.shutdown();
}

#[test]
fn m14_a_configured_credential_that_is_not_presented_is_refused() {
    let (node, _d) = fixture("m14-noauth", 1);
    let server = bind_tokened(&node);
    let (_, body) = post(&server.addr(), &req("getbalance", json!([])));
    assert_eq!(
        parse(&body)["error"]["code"],
        -41,
        "expected Unauthenticated: {body}"
    );
    server.shutdown();
}

#[test]
fn m14_a_wrong_credential_is_refused() {
    let (node, _d) = fixture("m14-wrong", 1);
    let server = bind_tokened(&node);
    for wrong in [
        "",
        "m14-test-credentia",
        "m14-test-credentialX",
        "M14-TEST-CREDENTIAL",
    ] {
        let (_, body) = post_as(&server.addr(), &req("getbalance", json!([])), Some(wrong));
        assert_eq!(
            parse(&body)["error"]["code"],
            -41,
            "credential {wrong:?} was accepted: {body}"
        );
    }
    server.shutdown();
}

#[test]
fn m14_the_right_credential_reaches_the_wallet() {
    let (node, _d) = fixture("m14-right", 1);
    let server = bind_tokened(&node);
    let (status, body) = post_as(
        &server.addr(),
        &req("getbalance", json!([])),
        Some(TEST_TOKEN),
    );
    assert_eq!(status, 200);
    let v = parse(&body);
    assert!(
        v["error"].is_null(),
        "an authenticated wallet read was refused: {body}"
    );
    assert!(v["result"].is_object(), "{body}");
    server.shutdown();
}

#[test]
fn m14_the_bare_header_form_is_accepted_too() {
    let (node, _d) = fixture("m14-bare", 1);
    let server = bind_tokened(&node);
    let a = server.addr();
    let body_text = req("getbalance", json!([]));
    let mut stream = TcpStream::connect(a).unwrap();
    let request = format!(
        "POST / HTTP/1.1\r\nHost: {a}\r\nContent-Type: application/json\r\nx-veltris-token: {TEST_TOKEN}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body_text}",
        body_text.len()
    );
    stream.write_all(request.as_bytes()).unwrap();
    stream.flush().unwrap();
    let mut raw = String::new();
    stream.read_to_string(&mut raw).unwrap();
    let payload = raw.split_once("\r\n\r\n").map(|(_, p)| p).unwrap_or("");
    assert!(
        parse(payload)["error"].is_null(),
        "lower-case header form refused: {payload}"
    );
    server.shutdown();
}

#[test]
fn m14_importprivkey_is_refused_even_with_the_right_credential() {
    // A private key in a request body is a secret in the wrong place whatever
    // the caller's standing.
    let (node, _d) = fixture("m14-privkey", 1);
    let server = bind_tokened(&node);
    let (_, body) = post_as(
        &server.addr(),
        &req("importprivkey", json!(["not-a-key"])),
        Some(TEST_TOKEN),
    );
    assert_eq!(
        parse(&body)["error"]["code"],
        -43,
        "expected Forbidden: {body}"
    );
    server.shutdown();
}

#[test]
fn m14_a_batch_hiding_a_wallet_method_is_refused_whole() {
    let (node, _d) = fixture("m14-batch", 1);
    let server = bind_default(&node);
    let batch = json!([
        {"jsonrpc":"2.0","id":1,"method":"ping"},
        {"jsonrpc":"2.0","id":2,"method":"getblockcount"},
        {"jsonrpc":"2.0","id":3,"method":"sendtoaddress","params":["x",1]}
    ])
    .to_string();
    let (status, body) = post(&server.addr(), &batch);
    assert_eq!(status, 200);
    let v = parse(&body);
    // One refusal for the whole batch, not a per-element array: nothing ran.
    assert_eq!(v["error"]["code"], -40, "{body}");
    assert!(
        !v.is_array(),
        "a partly-refused batch must not execute its allowed elements"
    );
    server.shutdown();
}

#[test]
fn m14_an_unknown_method_is_refused_without_revealing_that_it_is_unknown() {
    let (node, _d) = fixture("m14-unknown", 1);
    let server = bind_default(&node);
    let (_, unknown) = post(&server.addr(), &req("drainwallet", json!([])));
    let (_, forbidden) = post(&server.addr(), &req("importprivkey", json!(["x"])));
    assert_eq!(
        parse(&unknown)["error"]["message"],
        parse(&forbidden)["error"]["message"],
        "refusals distinguish an invented method from a real one, which maps the surface"
    );
    server.shutdown();
}

#[test]
fn m14_a_malformed_body_still_gets_the_parser_s_answer_not_a_policy_refusal() {
    // The policy layer must not take over an answer that belongs elsewhere.
    let (node, _d) = fixture("m14-parse", 1);
    let server = bind_default(&node);
    let (status, body) = post(&server.addr(), "{not json");
    assert_eq!(status, 200);
    assert_eq!(
        parse(&body)["error"]["code"],
        super::errors::PARSE_ERROR,
        "{body}"
    );
    server.shutdown();
}

#[test]
fn m14_a_notification_for_a_gated_method_is_refused_rather_than_silently_executed() {
    // A notification has no id and expects no reply, so a gate that only
    // rewrote responses would let it through and execute it.
    let (node, _d) = fixture("m14-notify", 1);
    let server = bind_default(&node);
    let (status, body) = post(
        &server.addr(),
        &json!({"jsonrpc":"2.0","method":"stop"}).to_string(),
    );
    assert_eq!(
        status, 200,
        "a refused notification is answered, not dropped: {body}"
    );
    assert_eq!(parse(&body)["error"]["code"], -40, "{body}");
    assert!(
        !node.lock().unwrap().is_stopping(),
        "a notification executed a gated method"
    );
    server.shutdown();
}

/// Send one complete, well-formed POST and return whatever comes back.
///
/// Unlike [`post`], this never unwraps: a rate-limited caller is answered 429 and
/// then closed, which arrives as `ConnectionReset`, and a test about rate limiting
/// must be able to observe that rather than panic on it.
#[cfg(test)]
fn post_tolerant(addr: &std::net::SocketAddr, body: &str, wait: std::time::Duration) -> String {
    use std::io::{Read as _, Write as _};
    let Ok(mut c) = std::net::TcpStream::connect(addr) else {
        return String::new();
    };
    c.set_read_timeout(Some(wait)).ok();
    let head = format!(
        "POST / HTTP/1.1\r\nHost: x\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n",
        body.len()
    );
    let _ = c.write_all(head.as_bytes());
    let _ = c.write_all(body.as_bytes());
    let mut out = String::new();
    let _ = c.read_to_string(&mut out);
    out
}

#[test]
fn a_rate_limited_caller_is_refused_before_its_declared_body_is_read() {
    // The seventh required adversarial control, and the one this suite did not
    // have. Six were covered -- slow headers, slow bodies, oversized declared
    // lengths, idle connections, worker occupancy and abrupt termination -- but
    // nothing exercised RATE-LIMIT REJECTION over a real socket, so the ordering
    // that makes it cheap was asserted only by reading the code.
    //
    // `serve_connection` decides the rate limit from the peer address ALONE,
    // before a single byte of the request is read. This proves it: the refused
    // caller declares a body at the cap and sends NONE, and must still be
    // answered at once. If the limiter ran after the read it would cost the full
    // read deadline -- exactly the defect measured in the economic faucet's first
    // wiring at "a refused caller cost 10.0171593s".
    use std::io::{Read as _, Write as _};

    let (node, _d) = fixture("ratelimit-socket", 1);
    let hardening = crate::net_hardening::Hardening::shared(
        crate::net_hardening::ServiceKind::JsonRpc,
        crate::net_hardening::HardeningLimits {
            request_burst: 2,
            requests_per_sec: 1,
            ..crate::net_hardening::HardeningLimits::testing()
        },
    )
    .expect("hardening");
    let server =
        RpcServer::bind_hardened(Arc::clone(&node), "127.0.0.1:0", 2, Arc::clone(&hardening))
            .unwrap();
    let addr = server.addr();

    // Spend the burst, and confirm it was actually spent. Without this check the
    // test could pass for the wrong reason -- or, as a first draft of it did,
    // fail at 408 because the warm-up requests were malformed and never counted.
    let body = req("getblockcount", json!([]));
    let mut saw_429 = false;
    for _ in 0..12 {
        let r = post_tolerant(&addr, &body, std::time::Duration::from_secs(5));
        if r.starts_with("HTTP/1.1 429") {
            saw_429 = true;
            break;
        }
    }
    assert!(
        saw_429,
        "the burst was never exhausted, so this test would prove nothing about rate limiting"
    );

    // Now the measurement: a refused caller declaring a body at the cap, sending
    // none of it.
    let started = std::time::Instant::now();
    let mut c = std::net::TcpStream::connect(addr).expect("connect");
    c.set_read_timeout(Some(std::time::Duration::from_secs(20)))
        .ok();
    let head = format!(
        "POST / HTTP/1.1\r\nHost: x\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n",
        crate::http_util::MAX_HTTP_BODY_BYTES
    );
    let _ = c.write_all(head.as_bytes());
    let mut out = String::new();
    let _ = c.read_to_string(&mut out);
    let elapsed = started.elapsed();

    assert!(
        out.starts_with("HTTP/1.1 429"),
        "a rate-limited caller must be refused with 429: {out:?}"
    );
    assert!(
        elapsed < std::time::Duration::from_secs(3),
        "the refusal cost {elapsed:?}, so the limiter ran AFTER the body read, not before"
    );
    server.shutdown();
}
