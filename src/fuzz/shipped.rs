//! Fuzz targets for the shipped `veltris-node` stack (Phase 127 hardening).
//!
//! The fourteen targets in [`super::targets`] were written for the earlier
//! prototype stack and are the set Mainnet-Criteria M-20 names; they are left
//! exactly as they are. The targets here cover what `veltris-node` itself reads
//! from peers and from its data directory:
//!
//! | target | untrusted input | production entry points |
//! |---|---|---|
//! | `vfp1_frame` | a header-protocol frame from a peer | `frozen_p2p::{frame_total_len, decode_message, respond_bytes}` |
//! | `vbp1_frame` | a block-body-protocol frame from a peer | `body_p2p::{frame_total_len, decode_message, respond_bytes}`, then `CanonicalHeader::deserialize` / `BlockBody::deserialize` on a delivered body |
//! | `vtp1_frame` | a transaction-relay frame from a peer | `tx_p2p::{frame_total_len, decode_message, respond_bytes}`, then `Transaction::deserialize` on a delivered transaction |
//! | `econ_tx` | a relayed transaction's bytes | `Transaction::deserialize`, then `econ_mempool::Mempool::admit` |
//! | `econ_body` | a delivered block body's bytes | `BlockBody::deserialize`, then `econ_block::validate_economic_block` |
//! | `vwlt_wallet` | `wallet.vwlt` | `econ_wallet_store::WalletDocument::decode` and `classify`; with mode bit 1, `decode_encrypted_with` on a payload sealed by the harness |
//! | `send_request` | files under the data directory's `send/` | `send::parse_request`, the `.signed` journal parse, `Address::decode`, `parse_amount` / `parse_fee` |
//! | `node_toml` | `node.toml` | `NodeConfig::from_toml` (parse + `validate`) |
//! | `seed_list` | `seeds` / `peers` / `relay_peers` entries | `NodeConfig::validate`, `NodeConfig::peers_for`, and the `SocketAddr` parse the node dials with |
//!
//! # Inputs that carry a checksum
//!
//! Every wire frame ends in a CRC-32C and a wallet file in a BLAKE3 integrity
//! hash, so almost no mutated input would get past them. The frame and wallet
//! targets therefore read a leading **mode byte**: even, the remaining bytes go
//! to the decoder unchanged (this exercises the checksum rejection itself); odd,
//! the harness computes the checksum the way any peer or file writer can, and
//! the decoder still verifies it. Nothing in the production path is skipped.
//!
//! # Properties
//!
//! As in [`super`], a target panics only on a property violation: a decoder
//! that accepts something it cannot re-encode byte-for-byte, a bound exceeded,
//! a responder answering with a frame its own decoder refuses, an admitted
//! transaction or accepted block whose signatures do not verify independently,
//! an undo record that does not restore the parent, a configuration that
//! validates but cannot be dialled, or a secret reaching `Debug` output.
//! Malformed input must simply be refused.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashSet};
use std::net::SocketAddr;

use ed25519_dalek::{Signer, SigningKey};

use super::Target;
use crate::authorization::{TxSighashCache, pubkey_hash, sighash, verify_input_authorization};
use crate::block_body::{
    BlockBody, MAX_BLOCK_BODY_BYTES, OUTPUT_TYPE_P2PKH_ED25519, SEQUENCE_FINAL, Transaction,
    TxInput, TxOutput,
};
use crate::body_p2p;
use crate::econ_address::{Address, AddressNetwork};
use crate::econ_block::{block_subsidy, validate_economic_block};
use crate::econ_mempool::{Mempool, MempoolConfig, TxAdmissionResult};
use crate::econ_node::NodeConfig;
use crate::econ_node::config::Transport;
use crate::econ_node::send::{
    MAX_EXPLICIT_FEE_STARDUST, MAX_REQUEST_BYTES, SEND_VERSION, SignedJournal, is_request_id,
    parse_amount, parse_fee, parse_request,
};
use crate::econ_node::testnet;
use crate::econ_wallet_store::{
    ENC_HEADER_LEN, FileState, KdfParams, Keyring, MAX_LABEL_BYTES, Passphrase, WalletCipher,
    WalletDocument, WalletStoreError, classify,
};
use crate::frozen_chain::FrozenChain;
use crate::frozen_p2p::{self, FrozenIdentity};
use crate::header::{CanonicalHeader, HEADER_LEN};
use crate::tx_p2p;
use crate::types::{format_vltr, parse_vltr};
use crate::utxo::{OutPoint, Utxo, UtxoSet, disconnect_block};
use crate::{MAX_SUPPLY_STARDUST, STARDUST_PER_VLTR};

/// Bytes in a frame prefix (magic 4 + tag 1 + length 4); the same in all three
/// protocols.
const PREFIX: usize = 9;

/// The value the harness gives a coin it creates for an otherwise unknown input.
const FUNDED_COIN: u64 = 10 * STARDUST_PER_VLTR;

/// At most this many entries are taken from a `seed_list` input.
const MAX_SEED_ENTRIES: usize = 64;

/// The wallet file's integrity domain tag (`econ_wallet_store`'s file format).
const WALLET_INTEGRITY_TAG: &[u8] = b"Veltris/wallet-store/1";

// ---------------- registry ----------------

/// The shipped-stack targets, in a stable order.
pub fn targets() -> Vec<Target> {
    vec![
        Target {
            name: "vfp1_frame",
            run: vfp1_frame,
            deterministic: true,
        },
        Target {
            name: "vbp1_frame",
            run: vbp1_frame,
            deterministic: true,
        },
        Target {
            name: "vtp1_frame",
            run: vtp1_frame,
            deterministic: true,
        },
        Target {
            name: "econ_tx",
            run: econ_tx,
            deterministic: true,
        },
        Target {
            name: "econ_body",
            run: econ_body,
            deterministic: true,
        },
        Target {
            name: "vwlt_wallet",
            run: vwlt_wallet,
            deterministic: true,
        },
        Target {
            name: "send_request",
            run: send_request,
            deterministic: true,
        },
        Target {
            name: "node_toml",
            run: node_toml,
            deterministic: true,
        },
        Target {
            name: "seed_list",
            run: seed_list,
            deterministic: true,
        },
    ]
}

/// The seed corpus for a shipped target, or `None` for any other name.
pub fn seeds(name: &str) -> Option<Vec<(&'static str, Vec<u8>)>> {
    let mut out = match name {
        "vfp1_frame" => framed_seeds(
            &[
                ("hello_raw", "hello_sealed"),
                ("tip_raw", "tip_sealed"),
                ("get_headers_raw", "get_headers_sealed"),
                ("headers_raw", "headers_sealed"),
                ("reject_raw", "reject_sealed"),
            ],
            vfp1_messages().iter().map(frozen_p2p::encode_message),
        ),
        "vbp1_frame" => framed_seeds(
            &[
                ("inventory_raw", "inventory_sealed"),
                ("request_raw", "request_sealed"),
                ("body_raw", "body_sealed"),
                ("not_found_raw", "not_found_sealed"),
                ("reject_raw", "reject_sealed"),
                ("announce_raw", "announce_sealed"),
            ],
            vbp1_messages().iter().map(body_p2p::encode_message),
        ),
        "vtp1_frame" => framed_seeds(
            &[
                ("inventory_raw", "inventory_sealed"),
                ("request_raw", "request_sealed"),
                ("transaction_raw", "transaction_sealed"),
                ("not_found_raw", "not_found_sealed"),
                ("reject_raw", "reject_sealed"),
                ("announce_raw", "announce_sealed"),
            ],
            vtp1_messages().iter().map(tx_p2p::encode_message),
        ),
        "econ_tx" => vec![
            ("valid_spend", fixture().spend.serialize()),
            ("coinbase", fixture().coinbase.serialize()),
            ("two_inputs", unsigned_two_input_tx().serialize()),
        ],
        "econ_body" => vec![
            ("coinbase_only", fixture().coinbase_block.serialize()),
            ("coinbase_and_spend", fixture().spend_block.serialize()),
        ],
        "vwlt_wallet" => {
            let bytes = sample_wallet().encode();
            let body = bytes[..bytes.len() - 32].to_vec();
            let payload = body[16..].to_vec();
            vec![
                ("wallet_raw", [vec![0u8], bytes].concat()),
                ("wallet_sealed", [vec![1u8], body].concat()),
                ("wallet_encrypted_payload", [vec![2u8], payload].concat()),
            ]
        }
        "send_request" => vec![
            ("request", sample_request_json().into_bytes()),
            ("journal", sample_journal_json().into_bytes()),
            ("amount", b"1.5".to_vec()),
            ("fee", b"0.00000001".to_vec()),
            ("address", testnet::faucet_address().encode().into_bytes()),
        ],
        "node_toml" => vec![
            (
                "default",
                NodeConfig::default()
                    .to_toml()
                    .expect("the default config renders")
                    .into_bytes(),
            ),
            ("peers", sample_config().to_toml().unwrap().into_bytes()),
        ],
        "seed_list" => vec![
            (
                "addresses",
                b"203.0.113.5\n198.51.100.7:28444\n[2001:db8::1]:28444".to_vec(),
            ),
            ("hostname", b"seed.example.org".to_vec()),
            ("bare_ipv6", b"2001:db8::1".to_vec()),
        ],
        _ => return None,
    };
    out.push(("empty", Vec::new()));
    out.push(("garbage", b"\x00\x01\x02\xff\xfe not-a-thing".to_vec()));
    Some(out)
}

/// Each encoded frame twice, under its pair of names: raw (mode 0), and as tag
/// + payload for the harness to frame (mode 1).
fn framed_seeds(
    names: &[(&'static str, &'static str)],
    frames: impl Iterator<Item = Vec<u8>>,
) -> Vec<(&'static str, Vec<u8>)> {
    let mut out = Vec::new();
    for (&(raw, sealed), f) in names.iter().zip(frames) {
        out.push((raw, [vec![0u8], f.clone()].concat()));
        let payload = &f[PREFIX..f.len() - 4];
        out.push((sealed, [vec![1u8, f[4]], payload.to_vec()].concat()));
    }
    out
}

// ---------------- frame helpers ----------------

/// CRC-32C (Castagnoli), as the three protocols compute it over tag, length and
/// payload. Checked against the encoders in this module's tests.
fn crc32c(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in data {
        crc ^= b as u32;
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ 0x82F6_3B78
            } else {
                crc >> 1
            };
        }
    }
    crc ^ 0xFFFF_FFFF
}

/// A frame with `magic`, `tag`, `payload` and the correct CRC.
fn seal_frame(magic: &[u8], tag: u8, payload: &[u8]) -> Vec<u8> {
    let mut f = Vec::with_capacity(PREFIX + payload.len() + 4);
    f.extend_from_slice(magic);
    f.push(tag);
    f.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    f.extend_from_slice(payload);
    let crc = crc32c(&f[4..]);
    f.extend_from_slice(&crc.to_le_bytes());
    f
}

/// The frame a mode-prefixed input stands for, or `None` for an empty input.
fn frame_from(data: &[u8], magic: &[u8]) -> Option<Vec<u8>> {
    let (&mode, rest) = data.split_first()?;
    if mode & 1 == 0 {
        return Some(rest.to_vec());
    }
    let (&tag, payload) = rest.split_first().unwrap_or((&0, &[]));
    Some(seal_frame(magic, tag, payload))
}

/// What every protocol's framing must satisfy for an accepted frame: it is the
/// unique encoding of what was decoded, and the streaming length reader agrees
/// with it.
fn check_accepted_frame(
    frame: &[u8],
    reencoded: &[u8],
    total_len: Result<usize, String>,
    max: usize,
) {
    assert_eq!(
        reencoded, frame,
        "an accepted frame is not the canonical encoding of what it decoded to"
    );
    assert!(
        frame.len() <= max,
        "an accepted frame exceeds the size bound"
    );
    assert_eq!(
        total_len,
        Ok(frame.len()),
        "frame_total_len disagrees with an accepted frame's length"
    );
}

/// A streaming reader that learns a length from the prefix must never be able to
/// hand the decoder a frame of any other length and have it accepted.
fn check_prefix_agreement<E>(frame: &[u8], total_len: Result<usize, E>, decoded_ok: bool) {
    if let Ok(n) = total_len {
        if n != frame.len() {
            assert!(
                !decoded_ok,
                "a frame was accepted although its prefix declares another length"
            );
        }
    }
}

// ---------------- shared fixtures ----------------

/// Values every economic target needs, built once per thread.
struct Fixture {
    spend: Transaction,
    coinbase: Transaction,
    coinbase_block: BlockBody,
    spend_block: BlockBody,
}

thread_local! {
    static FIXTURE: &'static Fixture = Box::leak(Box::new(build_fixture()));
    static VFP1_SERVER: RefCell<Option<(FrozenChain, FrozenIdentity)>> = const { RefCell::new(None) };
    static VTP1_SOURCE: RefCell<Option<Mempool>> = const { RefCell::new(None) };
}

fn fixture() -> &'static Fixture {
    FIXTURE.with(|f| *f)
}

fn faucet_key() -> SigningKey {
    SigningKey::from_bytes(&testnet::faucet_secret())
}

/// Sign every input of `tx` against `coins` (outpoint → spent coin) with `key`.
fn sign_all(tx: &mut Transaction, coins: &BTreeMap<OutPoint, Utxo>, key: &SigningKey) {
    let cache = TxSighashCache::new(tx);
    let sigs: Vec<[u8; 64]> = (0..tx.inputs.len())
        .map(|i| {
            let inp = &tx.inputs[i];
            let coin = &coins[&OutPoint::new(inp.prev_txid, inp.prev_index)];
            let h = sighash(
                tx,
                &cache,
                i,
                coin.amount,
                coin.output_type,
                &coin.pkh,
                testnet::CHAIN_ID,
            );
            key.sign(&h).to_bytes()
        })
        .collect();
    for (inp, s) in tx.inputs.iter_mut().zip(sigs) {
        inp.signature = s;
    }
}

fn build_fixture() -> Fixture {
    let key = faucet_key();
    let allocs: BTreeMap<OutPoint, Utxo> = testnet::allocations()
        .iter()
        .map(|(o, u)| (*o, u.clone()))
        .collect();
    let op = testnet::allocation_outpoint(0);
    let fee = STARDUST_PER_VLTR / 100;
    let mut spend = Transaction {
        version: crate::block_body::TX_VERSION,
        inputs: vec![TxInput {
            prev_txid: op.txid,
            prev_index: op.index,
            pubkey: key.verifying_key().to_bytes(),
            signature: [0u8; 64],
            sequence: SEQUENCE_FINAL,
        }],
        outputs: vec![
            TxOutput {
                amount: 500 * STARDUST_PER_VLTR,
                output_type: OUTPUT_TYPE_P2PKH_ED25519,
                pkh: [0x55u8; 32],
            },
            TxOutput {
                amount: testnet::FAUCET_OUTPUT_STARDUST - 500 * STARDUST_PER_VLTR - fee,
                output_type: OUTPUT_TYPE_P2PKH_ED25519,
                pkh: testnet::faucet_pkh(),
            },
        ],
        locktime: 0,
    };
    sign_all(&mut spend, &allocs, &key);
    let coinbase_out = |amount| TxOutput {
        amount,
        output_type: OUTPUT_TYPE_P2PKH_ED25519,
        pkh: [0x66u8; 32],
    };
    let coinbase = Transaction::new_coinbase(1, [0u8; 24], vec![coinbase_out(block_subsidy(1))]);
    let coinbase_with_fee =
        Transaction::new_coinbase(1, [0u8; 24], vec![coinbase_out(block_subsidy(1) + fee)]);
    Fixture {
        coinbase_block: BlockBody {
            transactions: vec![coinbase.clone()],
        },
        spend_block: BlockBody {
            transactions: vec![coinbase_with_fee, spend.clone()],
        },
        spend,
        coinbase,
    }
}

/// A transaction spending two unknown outpoints, unsigned.
fn unsigned_two_input_tx() -> Transaction {
    let input = |b: u8| TxInput {
        prev_txid: [b; 32],
        prev_index: 0,
        pubkey: [b; 32],
        signature: [0u8; 64],
        sequence: SEQUENCE_FINAL,
    };
    Transaction {
        version: crate::block_body::TX_VERSION,
        inputs: vec![input(1), input(2)],
        outputs: vec![TxOutput {
            amount: STARDUST_PER_VLTR,
            output_type: OUTPUT_TYPE_P2PKH_ED25519,
            pkh: [3u8; 32],
        }],
        locktime: 0,
    }
}

/// The confirmed coins a fuzzed transaction or block is judged against: the
/// private testnet's genesis allocation, plus a coin locked to each input's own
/// public key for every outpoint not otherwise known. Inputs therefore reach
/// ownership and signature checks instead of stopping at "missing input".
/// `skip` names outpoints that must not be pre-funded (outputs a block creates).
fn funded_parent<'a>(
    txs: impl Iterator<Item = &'a Transaction>,
    skip: &HashSet<[u8; 32]>,
) -> UtxoSet {
    let mut set = testnet::allocations();
    for tx in txs {
        if tx.is_coinbase() {
            continue;
        }
        for inp in &tx.inputs {
            let op = OutPoint::new(inp.prev_txid, inp.prev_index);
            if skip.contains(&op.txid) || set.contains(&op) {
                continue;
            }
            set.insert(
                op,
                Utxo {
                    amount: FUNDED_COIN,
                    output_type: OUTPUT_TYPE_P2PKH_ED25519,
                    pkh: pubkey_hash(&inp.pubkey),
                    height_created: 0,
                    is_coinbase: false,
                },
            );
        }
    }
    set
}

/// An independent re-check that every input of `tx` is authorized by the coin
/// it spends.
fn assert_authorized(tx: &Transaction, coin_of: impl Fn(&OutPoint) -> Option<Utxo>, what: &str) {
    let cache = TxSighashCache::new(tx);
    for (i, inp) in tx.inputs.iter().enumerate() {
        let op = OutPoint::new(inp.prev_txid, inp.prev_index);
        let coin = coin_of(&op).unwrap_or_else(|| panic!("{what}: an input spends no known coin"));
        assert!(
            verify_input_authorization(
                tx,
                &cache,
                i,
                coin.amount,
                coin.output_type,
                &coin.pkh,
                testnet::CHAIN_ID
            )
            .is_ok(),
            "{what}: an input does not verify against the coin it spends"
        );
    }
}

/// The canonical-encoding properties of a decoded transaction.
fn check_tx_canonical(tx: &Transaction, bytes: &[u8]) {
    assert_eq!(
        tx.serialize(),
        bytes,
        "a transaction decoded from bytes it does not re-encode to"
    );
    assert_eq!(
        tx.id_serialization().len(),
        bytes.len(),
        "the id serialization changed the transaction's length"
    );
    assert!(!tx.inputs.is_empty() && !tx.outputs.is_empty());
    assert_eq!(tx.txid(), tx.txid(), "txid is non-deterministic");
}

/// The canonical-encoding properties of a decoded block body.
fn check_body_canonical(body: &BlockBody, bytes: &[u8]) {
    assert_eq!(
        body.serialize(),
        bytes,
        "a block body decoded from bytes it does not re-encode to"
    );
    assert!(bytes.len() <= MAX_BLOCK_BODY_BYTES);
    assert!(!body.transactions.is_empty());
    let mut ids = HashSet::new();
    for tx in &body.transactions {
        assert!(
            ids.insert(tx.txid()),
            "a body was accepted with a duplicate txid"
        );
    }
    assert_eq!(body.merkle_root(), body.merkle_root());
}

// ---------------- VFP1: headers ----------------

fn vfp1_server<R>(f: impl FnOnce(&FrozenChain, &FrozenIdentity) -> R) -> R {
    VFP1_SERVER.with(|cell| {
        if cell.borrow().is_none() {
            let spec = testnet::profile()
                .chain_config()
                .expect("the private testnet profile is complete")
                .spec;
            let chain = FrozenChain::new(spec).expect("the private testnet genesis is valid");
            let id = FrozenIdentity::for_chain(&chain);
            *cell.borrow_mut() = Some((chain, id));
        }
        let b = cell.borrow();
        let (chain, id) = b.as_ref().unwrap();
        f(chain, id)
    })
}

fn vfp1_messages() -> Vec<frozen_p2p::Message> {
    use frozen_p2p::{Message, RejectCode};
    let (identity, genesis_hash, genesis_header) =
        vfp1_server(|c, id| (id.clone(), c.genesis_hash(), c.genesis_spec().header()));
    vec![
        Message::Hello(identity),
        Message::Tip {
            height: 7,
            hash: genesis_hash,
        },
        Message::GetHeaders {
            max: 16,
            locator: vec![genesis_hash],
        },
        Message::Headers(vec![genesis_header.serialize()]),
        Message::Reject {
            code: RejectCode::Malformed,
            reason: "x".to_string(),
        },
    ]
}

/// VFP1 frames from a peer: the streaming length read, the decoder, and the
/// serving node's responder.
pub fn vfp1_frame(data: &[u8]) {
    use frozen_p2p::{
        MAX_HEADERS_PER_MSG, MAX_LOCATOR_ENTRIES, MAX_MESSAGE_SIZE, MAX_PROTOCOL_ID_LEN,
        MAX_REJECT_REASON_LEN, Message, decode_message, encode_message, frame_total_len,
    };
    let magic = &encode_message(&Message::Tip {
        height: 0,
        hash: [0; 32],
    })[..4];
    let Some(frame) = frame_from(data, magic) else {
        return;
    };
    let total = frame_total_len(&frame[..frame.len().min(PREFIX)]);
    let decoded = decode_message(&frame);
    check_prefix_agreement(&frame, total.clone(), decoded.is_ok());
    if let Ok(msg) = &decoded {
        check_accepted_frame(
            &frame,
            &encode_message(msg),
            total.map_err(|e| format!("{e:?}")),
            MAX_MESSAGE_SIZE,
        );
        match msg {
            Message::Hello(id) => assert!(id.protocol_id.len() <= MAX_PROTOCOL_ID_LEN),
            Message::GetHeaders { locator, .. } => assert!(locator.len() <= MAX_LOCATOR_ENTRIES),
            Message::Headers(hs) => {
                assert!(hs.len() <= MAX_HEADERS_PER_MSG);
                for h in hs {
                    assert!(
                        CanonicalHeader::deserialize(h).is_ok(),
                        "Headers accepted a non-canonical header"
                    );
                }
            }
            Message::Reject { reason, .. } => assert!(reason.len() <= MAX_REJECT_REASON_LEN),
            Message::Tip { .. } => {}
        }
    }
    // The serving side answers every request with a frame its own decoder accepts.
    let answer = vfp1_server(|chain, id| frozen_p2p::respond_bytes(chain, id, &frame));
    assert!(answer.len() <= MAX_MESSAGE_SIZE);
    assert!(
        decode_message(&answer).is_ok(),
        "the VFP1 responder produced a frame it cannot decode"
    );
}

// ---------------- VBP1: block bodies ----------------

/// A body provider serving exactly the fixture's coinbase block.
struct OneBlock {
    id: [u8; 32],
    header: CanonicalHeader,
    body: BlockBody,
}

impl body_p2p::BodyProvider for OneBlock {
    fn provider_body_inventory(&self) -> Vec<[u8; 32]> {
        vec![self.id]
    }
    fn provider_get_block(&self, hash: &[u8; 32]) -> Option<(CanonicalHeader, BlockBody)> {
        (hash == &self.id).then(|| (self.header, self.body.clone()))
    }
}

thread_local! {
    static VBP1_PROVIDER: &'static OneBlock = Box::leak(Box::new(build_one_block()));
}

fn build_one_block() -> OneBlock {
    let body = fixture().coinbase_block.clone();
    let header = CanonicalHeader {
        height: 1,
        prev_hash: [0x11u8; 32],
        merkle_root: body.merkle_root(),
        timestamp: 1_785_196_950,
        nbits: 0x1F08_0000,
        nonce: 0,
    };
    // Any fixed 32 bytes serve as the identity: the responder only matches it.
    let id = *blake3::hash(&header.serialize()).as_bytes();
    OneBlock { id, header, body }
}

fn vbp1_messages() -> Vec<body_p2p::Message> {
    use body_p2p::{Message, RejectCode};
    let p = VBP1_PROVIDER.with(|p| *p);
    vec![
        Message::InventoryBodies(vec![p.id]),
        Message::RequestBodies(vec![p.id, [9u8; 32]]),
        Message::BlockBody {
            header: p.header.serialize(),
            body: p.body.serialize(),
        },
        Message::BodyNotFound(vec![[9u8; 32]]),
        Message::RejectBody {
            code: RejectCode::Unexpected,
            reason: "x".to_string(),
        },
        Message::BodyAnnouncement(p.id),
    ]
}

/// VBP1 frames from a peer, including the header and body a `BlockBody`
/// delivery carries, which the receiving node decodes next.
pub fn vbp1_frame(data: &[u8]) {
    use body_p2p::{
        MAX_HASHES_PER_MSG, MAX_MESSAGE_SIZE, MAX_REJECT_REASON_LEN, Message, decode_message,
        encode_message, frame_total_len,
    };
    let magic = &encode_message(&Message::BodyAnnouncement([0; 32]))[..4];
    let Some(frame) = frame_from(data, magic) else {
        return;
    };
    let total = frame_total_len(&frame[..frame.len().min(PREFIX)]);
    let decoded = decode_message(&frame);
    check_prefix_agreement(&frame, total.clone(), decoded.is_ok());
    if let Ok(msg) = &decoded {
        check_accepted_frame(
            &frame,
            &encode_message(msg),
            total.map_err(|e| format!("{e:?}")),
            MAX_MESSAGE_SIZE,
        );
        match msg {
            Message::InventoryBodies(hs)
            | Message::RequestBodies(hs)
            | Message::BodyNotFound(hs) => assert!(hs.len() <= MAX_HASHES_PER_MSG),
            Message::RejectBody { reason, .. } => assert!(reason.len() <= MAX_REJECT_REASON_LEN),
            Message::BlockBody { header, body } => {
                assert_eq!(header.len(), HEADER_LEN);
                assert!(body.len() <= MAX_BLOCK_BODY_BYTES);
                // The receiver's next steps (`BodyDownloader::deliver`).
                let _ = CanonicalHeader::deserialize(header);
                if let Ok(b) = BlockBody::deserialize(body) {
                    check_body_canonical(&b, body);
                }
            }
            Message::BodyAnnouncement(_) => {}
        }
    }
    let answer = VBP1_PROVIDER.with(|p| body_p2p::respond_bytes(*p, &frame));
    assert!(answer.len() <= MAX_MESSAGE_SIZE);
    assert!(
        decode_message(&answer).is_ok(),
        "the VBP1 responder produced a frame it cannot decode"
    );
}

// ---------------- VTP1: transaction relay ----------------

fn with_vtp1_source<R>(f: impl FnOnce(&Mempool) -> R) -> R {
    VTP1_SOURCE.with(|cell| {
        if cell.borrow().is_none() {
            let mut pool = Mempool::new(MempoolConfig::default(), testnet::CHAIN_ID);
            pool.update_chain(testnet::allocations(), 1, &[], &[]);
            let admitted = pool.admit(fixture().spend.clone());
            assert!(
                matches!(admitted, Ok(TxAdmissionResult::Accepted { .. })),
                "the fixture spend must be admissible: {admitted:?}"
            );
            *cell.borrow_mut() = Some(pool);
        }
        let b = cell.borrow();
        f(b.as_ref().unwrap())
    })
}

fn vtp1_messages() -> Vec<tx_p2p::Message> {
    use tx_p2p::{Message, RejectCode};
    let txid = fixture().spend.txid();
    vec![
        Message::InventoryTx(vec![txid]),
        Message::RequestTx(vec![[9u8; 32], txid]),
        Message::Transaction(fixture().spend.serialize()),
        Message::TransactionNotFound(vec![[9u8; 32]]),
        Message::RejectTransaction {
            code: RejectCode::Malformed,
            reason: "x".to_string(),
        },
        Message::Announcement(txid),
    ]
}

/// VTP1 frames from a peer, including the transaction a delivery carries, which
/// the receiving node decodes next.
pub fn vtp1_frame(data: &[u8]) {
    use tx_p2p::{
        MAX_MESSAGE_SIZE, MAX_REJECT_REASON_LEN, MAX_TX_WIRE_BYTES, MAX_TXIDS_PER_MSG, Message,
        decode_message, encode_message, frame_total_len,
    };
    let magic = &encode_message(&Message::Announcement([0; 32]))[..4];
    let Some(frame) = frame_from(data, magic) else {
        return;
    };
    let total = frame_total_len(&frame[..frame.len().min(PREFIX)]);
    let decoded = decode_message(&frame);
    check_prefix_agreement(&frame, total.clone(), decoded.is_ok());
    if let Ok(msg) = &decoded {
        check_accepted_frame(
            &frame,
            &encode_message(msg),
            total.map_err(|e| format!("{e:?}")),
            MAX_MESSAGE_SIZE,
        );
        match msg {
            Message::InventoryTx(ids)
            | Message::RequestTx(ids)
            | Message::TransactionNotFound(ids) => assert!(ids.len() <= MAX_TXIDS_PER_MSG),
            Message::RejectTransaction { reason, .. } => {
                assert!(reason.len() <= MAX_REJECT_REASON_LEN)
            }
            Message::Transaction(bytes) => {
                assert!(bytes.len() <= MAX_TX_WIRE_BYTES);
                if let Ok(tx) = Transaction::deserialize(bytes) {
                    check_tx_canonical(&tx, bytes);
                }
            }
            Message::Announcement(_) => {}
        }
    }
    let answer = with_vtp1_source(|pool| tx_p2p::respond_bytes(pool, &frame));
    assert!(answer.len() <= MAX_MESSAGE_SIZE);
    assert!(
        decode_message(&answer).is_ok(),
        "the VTP1 responder produced a frame it cannot decode"
    );
}

// ---------------- economic transactions ----------------

/// A relayed transaction: decode, then admission to a mempool whose confirmed
/// set funds every input (see [`funded_parent`]).
pub fn econ_tx(data: &[u8]) {
    let Ok(tx) = Transaction::deserialize(data) else {
        return;
    };
    check_tx_canonical(&tx, data);

    let confirmed = funded_parent(std::iter::once(&tx), &HashSet::new());
    let mut pool = Mempool::new(MempoolConfig::default(), testnet::CHAIN_ID);
    pool.update_chain(confirmed.clone(), 1, &[], &[]);
    let result = pool.admit(tx.clone());
    if let Ok(TxAdmissionResult::Accepted { txid, fee, .. }) = result {
        assert!(!tx.is_coinbase(), "the mempool admitted a coinbase");
        assert_eq!(txid, tx.txid());
        let mut seen = HashSet::new();
        for inp in &tx.inputs {
            assert!(
                seen.insert((inp.prev_txid, inp.prev_index)),
                "the mempool admitted a transaction spending one outpoint twice"
            );
        }
        assert_authorized(&tx, |op| confirmed.get(op).cloned(), "admitted transaction");
        let inputs: u128 = tx
            .inputs
            .iter()
            .map(|i| {
                confirmed
                    .get(&OutPoint::new(i.prev_txid, i.prev_index))
                    .unwrap()
                    .amount as u128
            })
            .sum();
        let outputs: u128 = tx.outputs.iter().map(|o| o.amount as u128).sum();
        assert!(outputs <= inputs, "an admitted transaction creates value");
        assert_eq!(
            fee as u128,
            inputs - outputs,
            "the admitted fee is not Σin − Σout"
        );
        assert!(pool.contains(&txid));
        assert!(!pool.has_cycle());
    }
}

// ---------------- economic block bodies ----------------

/// A delivered block body: decode, then full economic validation against a
/// parent that funds every input from outside the block.
pub fn econ_body(data: &[u8]) {
    let Ok(body) = BlockBody::deserialize(data) else {
        return;
    };
    check_body_canonical(&body, data);

    let created: HashSet<[u8; 32]> = body.transactions.iter().map(|t| t.txid()).collect();
    let parent = funded_parent(body.transactions.iter(), &created);
    let height = body.transactions[0].coinbase_height().unwrap_or(1).max(1);
    let header = CanonicalHeader {
        height,
        prev_hash: [0u8; 32],
        merkle_root: body.merkle_root(),
        timestamp: 0,
        nbits: 0,
        nonce: 0,
    };
    let before = testnet::total_allocation();
    let Ok(out) = validate_economic_block(&parent, &header, &body, testnet::CHAIN_ID, before)
    else {
        return;
    };

    // Coinbase first and only first.
    assert!(
        body.transactions[0].is_coinbase(),
        "accepted without a leading coinbase"
    );
    assert!(
        body.transactions[1..].iter().all(|t| !t.is_coinbase()),
        "accepted a second coinbase"
    );
    // Every spend is authorized by the coin it spends, from the parent or from an
    // earlier transaction in the same block.
    let mut in_block: BTreeMap<OutPoint, Utxo> = BTreeMap::new();
    for tx in &body.transactions {
        if !tx.is_coinbase() {
            assert_authorized(
                tx,
                |op| {
                    in_block
                        .get(op)
                        .cloned()
                        .or_else(|| parent.get(op).cloned())
                },
                "accepted block",
            );
        }
        let txid = tx.txid();
        for (i, o) in tx.outputs.iter().enumerate() {
            in_block.insert(
                OutPoint::new(txid, i as u32),
                Utxo {
                    amount: o.amount,
                    output_type: o.output_type,
                    pkh: o.pkh,
                    height_created: height,
                    is_coinbase: tx.is_coinbase(),
                },
            );
        }
    }
    // Accounting.
    let ceiling = block_subsidy(height) as u128 + out.total_fees as u128;
    assert!(
        out.coinbase_amount as u128 <= ceiling,
        "accepted a coinbase above subsidy + fees"
    );
    assert_eq!(out.subsidy, block_subsidy(height));
    assert_eq!(
        out.net_issuance,
        out.coinbase_amount as i128 - out.total_fees as i128
    );
    assert_eq!(
        out.cumulative_issuance_after as i128,
        before as i128 + out.net_issuance
    );
    assert!(out.cumulative_issuance_after <= MAX_SUPPLY_STARDUST);
    // The undo record restores the parent exactly (the reorg rewind).
    let restored = disconnect_block(&out.child, &out.undo)
        .expect("an accepted block's undo record must apply to its own child");
    assert_eq!(restored, parent, "undo did not restore the parent UTXO set");
}

// ---------------- wallet.vwlt ----------------

fn sample_wallet() -> WalletDocument {
    let mut keyring = Keyring::new();
    keyring.import_secret([7u8; 32], "spend");
    keyring.import_watch_only(faucet_key().verifying_key().to_bytes(), "watch");
    keyring.import_watch_only_pkh([5u8; 32], "");
    WalletDocument {
        network: AddressNetwork::Testnet,
        chain_id: testnet::CHAIN_ID,
        birth_height: 3,
        keyring,
    }
}

/// `wallet.vwlt`: decode, with the integrity hash either taken as found (mode 0)
/// or computed by the harness (mode 1). With mode bit 1 set the input is instead
/// an encrypted wallet's payload, sealed by the harness and opened again
/// (M-13).
pub fn vwlt_wallet(data: &[u8]) {
    let Some((&mode, rest)) = data.split_first() else {
        return;
    };
    if mode & 2 == 2 {
        vwlt_encrypted_payload(rest);
        return;
    }
    let mut bytes = rest.to_vec();
    if mode & 1 == 1 {
        let mut h = blake3::Hasher::new();
        h.update(WALLET_INTEGRITY_TAG);
        h.update(&bytes);
        bytes.extend_from_slice(h.finalize().as_bytes());
    }
    // The classifier reads public framing only, never derives a key, and
    // admits nothing outside the decoder caps; the plaintext decoder refuses
    // whatever it calls encrypted, and agrees with it about plaintext.
    match classify(&bytes) {
        Ok(FileState::Encrypted(h)) => {
            assert!(h.kdf.within_caps(), "an out-of-cap header was classified");
            assert_eq!(
                ENC_HEADER_LEN + h.ct_len as usize + 32,
                bytes.len(),
                "an encrypted header was classified with the wrong length"
            );
            assert_eq!(
                WalletDocument::decode(&bytes),
                Err(WalletStoreError::Encrypted),
                "the plaintext decoder must refuse an encrypted file"
            );
        }
        Ok(FileState::Plaintext) | Err(_) => {}
    }
    let Ok(doc) = WalletDocument::decode(&bytes) else {
        return;
    };
    assert_eq!(
        classify(&bytes),
        Ok(FileState::Plaintext),
        "a decoded plaintext wallet must classify as plaintext"
    );
    // Re-encoding and decoding again yields the same document.
    let again = WalletDocument::decode(&doc.encode())
        .expect("a decoded wallet must re-encode to a decodable file");
    assert_eq!(
        again, doc,
        "a wallet does not survive encode/decode unchanged"
    );
    // Stored keys are consistent with themselves.
    for key in doc.keyring.keys() {
        assert!(key.label.len() <= MAX_LABEL_BYTES);
        if let Some(pk) = key.pubkey {
            assert_eq!(
                key.pkh,
                pubkey_hash(&pk),
                "a stored pkh does not match its key"
            );
        }
        if let Some(secret) = key.secret() {
            assert_eq!(Some(secret.public_key()), key.pubkey);
            // Secrets never reach Debug output.
            let shown = format!("{doc:?}");
            assert!(
                !shown.contains(&hex::encode(secret.expose_secret())),
                "a wallet secret reached Debug output"
            );
        }
    }
}

/// The encrypted form's payload parser, reached the only way it can be: seal
/// the bytes under a fixed test key, then open the file. It must agree with the
/// plaintext decoder on the same payload, and whatever it accepts must survive
/// re-sealing. Cheap Argon2 parameters, derived once.
fn vwlt_encrypted_payload(payload: &[u8]) {
    static CIPHER: std::sync::OnceLock<WalletCipher> = std::sync::OnceLock::new();
    let cipher = CIPHER.get_or_init(|| {
        let p = Passphrase::for_unlock(b"fuzz harness passphrase".to_vec()).unwrap();
        WalletCipher::derive(
            &p,
            [0x11u8; 16],
            KdfParams {
                m_kib: 8,
                t: 1,
                p: 1,
            },
        )
        .expect("a cheap in-cap key derives")
    });
    let network = AddressNetwork::Testnet;
    let Ok(sealed) = crate::econ_wallet_store::seal(network, testnet::CHAIN_ID, cipher, payload)
    else {
        return;
    };
    let opened = WalletDocument::decode_encrypted_with(&sealed, network, testnet::CHAIN_ID, cipher);
    // The same payload as a plaintext file.
    let mut plain = Vec::with_capacity(16 + payload.len() + 32);
    plain.extend_from_slice(b"VWLT");
    plain.extend_from_slice(&1u32.to_le_bytes());
    plain.push(network.to_byte());
    plain.extend_from_slice(&[0, 0, 0]);
    plain.extend_from_slice(&testnet::CHAIN_ID.to_le_bytes());
    plain.extend_from_slice(payload);
    let mut h = blake3::Hasher::new();
    h.update(WALLET_INTEGRITY_TAG);
    h.update(&plain);
    plain.extend_from_slice(h.finalize().as_bytes());
    let decoded = WalletDocument::decode(&plain);
    if payload.len() >= 12 {
        assert_eq!(
            opened.as_ref().ok(),
            decoded.as_ref().ok(),
            "the encrypted and plaintext payload parsers disagree"
        );
    }
    let Ok(doc) = opened else {
        return;
    };
    let again = doc
        .encode_encrypted(cipher)
        .expect("an accepted wallet must re-seal");
    assert_eq!(
        WalletDocument::decode_encrypted_with(&again, network, testnet::CHAIN_ID, cipher)
            .expect("a re-sealed wallet must open"),
        doc,
        "an encrypted wallet does not survive encode/decode unchanged"
    );
}

// ---------------- send/ request files ----------------

const SAMPLE_REQUEST_ID: &str = "00112233445566778899aabbccddeeff";

fn sample_request_json() -> String {
    format!(
        "{{\"version\":{SEND_VERSION},\"id\":\"{SAMPLE_REQUEST_ID}\",\"network\":\"{}\",\
         \"to\":\"{}\",\"amount_stardust\":150000000,\"fee_stardust\":null,\
         \"created_unix\":1785197000}}",
        testnet::NETWORK_ID,
        testnet::faucet_address().encode()
    )
}

fn sample_journal_json() -> String {
    let tx = &fixture().spend;
    serde_json::to_string(&SignedJournal {
        version: SEND_VERSION,
        id: SAMPLE_REQUEST_ID.to_string(),
        txid: hex::encode(tx.txid()),
        tx_hex: hex::encode(tx.serialize()),
        to: testnet::faucet_address().encode(),
        amount_stardust: 500 * STARDUST_PER_VLTR,
        fee_stardust: STARDUST_PER_VLTR / 100,
        change_stardust: 1,
        signed_unix: 1_785_197_001,
    })
    .expect("a journal serializes")
}

/// The files `veltris-node send` and the running node exchange: the request,
/// the signed journal re-read after a crash, and the text fields inside them.
pub fn send_request(data: &[u8]) {
    if let Ok(req) = parse_request(data) {
        assert!(data.len() as u64 <= MAX_REQUEST_BYTES);
        assert_eq!(req.version, SEND_VERSION);
        assert!(
            is_request_id(&req.id),
            "accepted a request with a malformed id"
        );
        // The node's next step on the destination.
        if let Ok(addr) = Address::decode(&req.to) {
            assert_eq!(addr.encode(), req.to, "a non-canonical address decoded");
        }
    }

    // The journal, as the node re-reads it (`finish_from_journal`).
    if let Ok(j) = serde_json::from_slice::<SignedJournal>(data) {
        if let Some(tx) = hex::decode(&j.tx_hex)
            .ok()
            .and_then(|b| Transaction::deserialize(&b).ok())
        {
            assert_eq!(
                hex::decode(&j.tx_hex).unwrap(),
                tx.serialize(),
                "a journaled transaction is not canonical"
            );
        }
    }

    // Text fields: an address, and the CLI's amount and fee arguments.
    if data.len() <= 256 {
        if let Ok(text) = std::str::from_utf8(data) {
            if let Ok(addr) = Address::decode(text) {
                assert_eq!(addr.encode(), text, "a non-canonical address decoded");
            }
            if let Ok(v) = parse_amount(text) {
                assert!(v > 0, "parse_amount accepted zero");
                assert_eq!(parse_vltr(&format_vltr(v)), Some(v));
            }
            if let Ok(v) = parse_fee(text) {
                assert!(v <= MAX_EXPLICIT_FEE_STARDUST, "parse_fee exceeded the cap");
            }
        }
    }
}

// ---------------- node.toml and seed entries ----------------

fn sample_config() -> NodeConfig {
    let mut cfg = NodeConfig::default();
    cfg.peers = vec!["192.0.2.10".to_string(), "198.51.100.7:28444".to_string()];
    cfg.seeds = vec!["203.0.113.5".to_string()];
    cfg.relay_peers = vec!["[2001:db8::1]:28445".to_string()];
    cfg.services.observe_enabled = true;
    cfg
}

/// What `validate` promises the node: every entry it accepts can be dialled on
/// both transports, with the exact parse `Node::peers_for` uses.
fn check_dialable(cfg: &NodeConfig) {
    for transport in [Transport::Blocks, Transport::Relay] {
        for entry in cfg.peers_for(transport) {
            assert!(
                entry.parse::<SocketAddr>().is_ok(),
                "validate accepted a peer entry the node cannot dial"
            );
        }
    }
    assert!(cfg.hardening.limits().validate().is_ok());
    assert!(cfg.profile().is_ok());
    let _ = cfg.advisories();
    let _ = cfg.unroutable_relay_peers();
}

/// `node.toml`, through the same function `NodeConfig::load` uses.
pub fn node_toml(data: &[u8]) {
    let Ok(text) = std::str::from_utf8(data) else {
        return;
    };
    let Ok(cfg) = NodeConfig::from_toml(text) else {
        return;
    };
    check_dialable(&cfg);
    let rendered = cfg.to_toml().expect("an accepted config renders");
    let back = NodeConfig::from_toml(&rendered).expect("a rendered config is accepted again");
    assert_eq!(
        back, cfg,
        "node.toml does not survive render/parse unchanged"
    );
}

/// Seed, peer and relay-peer entries: one entry per line, placed in each list
/// of an otherwise default configuration.
pub fn seed_list(data: &[u8]) {
    let Ok(text) = std::str::from_utf8(data) else {
        return;
    };
    let entries: Vec<String> = text
        .split('\n')
        .take(MAX_SEED_ENTRIES)
        .map(str::to_string)
        .collect();
    for field in 0..3 {
        let mut cfg = NodeConfig::default();
        match field {
            0 => cfg.seeds = entries.clone(),
            1 => cfg.peers = entries.clone(),
            _ => cfg.relay_peers = entries.clone(),
        }
        // `check_dialable` also enforces the static-bootstrap rule: an accepted
        // entry parses as a socket address, so it is an IP literal and never a
        // name to resolve.
        if cfg.validate().is_ok() {
            check_dialable(&cfg);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The harness's framing is the protocols' own: sealing an encoder's tag and
    /// payload reproduces the encoder's frame, for every sample of all three.
    #[test]
    fn harness_framing_matches_the_encoders() {
        let frames: Vec<Vec<u8>> = vfp1_messages()
            .iter()
            .map(frozen_p2p::encode_message)
            .chain(vbp1_messages().iter().map(body_p2p::encode_message))
            .chain(vtp1_messages().iter().map(tx_p2p::encode_message))
            .collect();
        for f in frames {
            assert_eq!(seal_frame(&f[..4], f[4], &f[PREFIX..f.len() - 4]), f);
        }
    }

    /// The seeds reach the deep paths: the sample spend is admitted, both sample
    /// blocks validate, the sample wallet, request, journal and configs parse.
    #[test]
    fn seeds_reach_the_accepting_paths() {
        let fx = fixture();
        let mut pool = Mempool::new(MempoolConfig::default(), testnet::CHAIN_ID);
        pool.update_chain(testnet::allocations(), 1, &[], &[]);
        assert!(matches!(
            pool.admit(fx.spend.clone()),
            Ok(TxAdmissionResult::Accepted { .. })
        ));
        for body in [&fx.coinbase_block, &fx.spend_block] {
            let header = CanonicalHeader {
                height: 1,
                prev_hash: [0u8; 32],
                merkle_root: body.merkle_root(),
                timestamp: 0,
                nbits: 0,
                nonce: 0,
            };
            let parent = funded_parent(body.transactions.iter(), &HashSet::new());
            let r = validate_economic_block(
                &parent,
                &header,
                body,
                testnet::CHAIN_ID,
                testnet::total_allocation(),
            );
            assert!(r.is_ok(), "{r:?}");
        }
        assert!(WalletDocument::decode(&sample_wallet().encode()).is_ok());
        assert!(parse_request(sample_request_json().as_bytes()).is_ok());
        assert!(serde_json::from_str::<SignedJournal>(&sample_journal_json()).is_ok());
        assert!(NodeConfig::from_toml(&sample_config().to_toml().unwrap()).is_ok());
        for name in ["vfp1_frame", "vbp1_frame", "vtp1_frame"] {
            for (cat, s) in seeds(name).unwrap() {
                if !cat.ends_with("_raw") {
                    continue;
                }
                let ok = match name {
                    "vfp1_frame" => frozen_p2p::decode_message(&s[1..]).is_ok(),
                    "vbp1_frame" => body_p2p::decode_message(&s[1..]).is_ok(),
                    _ => tx_p2p::decode_message(&s[1..]).is_ok(),
                };
                assert!(ok, "{name} seed does not decode");
            }
        }
    }

    /// Seed names become corpus file names, so they must be unique per target,
    /// and every frame sample must have its pair of names.
    #[test]
    fn seed_names_are_unique() {
        let frames = [
            ("vfp1_frame", vfp1_messages().len()),
            ("vbp1_frame", vbp1_messages().len()),
            ("vtp1_frame", vtp1_messages().len()),
        ];
        for t in targets() {
            let s = seeds(t.name).expect("every shipped target has seeds");
            let names: HashSet<&str> = s.iter().map(|(n, _)| *n).collect();
            assert_eq!(names.len(), s.len(), "{}: duplicate seed name", t.name);
            if let Some((_, n)) = frames.iter().find(|(name, _)| *name == t.name) {
                assert_eq!(
                    s.len(),
                    2 * n + 2,
                    "{}: a frame sample lost its seed",
                    t.name
                );
            }
        }
    }

    /// Every shipped target survives a deterministic smoke sweep.
    #[test]
    fn smoke_all_shipped_targets_clean() {
        // THIS THREAD ONLY -- see `crate::fuzz::quiet_panics`. This was the
        // second of the two process-global hook windows (19,889 ms in the
        // cycle-14 authoritative run).
        let _quiet = crate::fuzz::quiet_panics::Quiet::here();
        let mut failures = Vec::new();
        for target in targets() {
            let report = super::super::smoke_target(&target, 0xC0FFEE, 40);
            assert!(report.executions > 0);
            for (input, msg) in report.failures {
                failures.push(format!("{}: {msg} (input={input})", target.name));
            }
        }
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }
}
