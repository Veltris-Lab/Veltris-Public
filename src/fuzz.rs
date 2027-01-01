//! fuzz: shared fuzz-target bodies, property checks, corpus, and a deterministic
//! smoke driver (Phase 52).
//!
//! Each target function takes raw bytes, attempts to parse/validate them through
//! the REAL Veltris code, and asserts security properties. A target must **panic
//! only on a genuine property violation** (invalid accepted, non-determinism,
//! leaked secret, cross-network acceptance, supply-cap bypass); malformed input
//! must be handled gracefully. The same functions are used by:
//!
//!   * the Linux `cargo fuzz` targets in `fuzz/fuzz_targets/*` (libFuzzer), and
//!   * the Windows-friendly `fuzz-smoke` binary and the `cargo test` smoke, which
//!     drive them over a seeded, deterministic mutation stream.
//!
//! This module contains no consensus logic — only checks over existing code.

use std::cell::RefCell;
use std::sync::Mutex;

use crate::chain::Chain;
use crate::mempool::Mempool;
use crate::network::Network;
use crate::p2p::PeerBook;
use crate::types::{Block, MerkleProof, Tx, hash_meets_difficulty, verify_merkle_proof};
use crate::veltrishash::{ACCESS_BYTES, VeltrisHashInput, VeltrisHashParams, veltris_hash};
use crate::wallet::{Wallet, address_from_public_key, is_valid_address, public_key_from_b64};

pub mod shipped;

/// Quieting a panic that a test MEANS to cause, without blinding the tests
/// running beside it.
///
/// THE DEFECT THIS REPLACES (cycle 15, Priority 4; found in cycle 14,
/// independently confirmed by Codex). Two tests in this crate did
///
/// ```text
///     let hook = std::panic::take_hook();
///     std::panic::set_hook(Box::new(|_| {}));
///     ... work that may panic ...
///     std::panic::set_hook(hook);
/// ```
///
/// and the panic hook is PROCESS-GLOBAL while `libtest` runs the suite as
/// parallel threads of ONE process. So for as long as either of those two tests
/// ran -- measured at 59,590 ms and 19,889 ms in the cycle-14 authoritative run
/// -- every other test's panic message went nowhere. Cycle 14's only Rust
/// failure was a test that named itself and gave no reason, and that is why: the
/// instrument was discarding the evidence. The second defect is in the same four
/// lines: if the work in the middle panics, the restore is never reached and the
/// empty hook stays installed for the rest of the process.
///
/// HOW THIS IS DIFFERENT, and the first point is the one that matters:
///
///   * THE SUPPRESSION IS THREAD-LOCAL. The hook consults a flag belonging to
///     the panicking thread and delegates to the hook that was already there
///     for every other thread. A test that quiets itself cannot quiet anything
///     else, by construction rather than by timing.
///   * THE GLOBAL HOOK IS SET ONCE, EVER, and what it is replaced with is
///     correct for every thread -- so there is no window during which the
///     process's diagnostics are wrong. "Avoid process-global mutation where
///     possible" is the requirement; one idempotent install that preserves
///     behaviour is as close to none as a global hook allows.
///   * RESTORATION IS A `Drop`, so it happens while the stack unwinds. The
///     earlier form could not: its restore was a statement after the panic.
///
/// `evidence/58-hookproof` is the dependency-free reproduction of the old
/// behaviour and is kept as the regression control; `ph901` and `ph902` in
/// this module's tests assert the two properties above directly.
pub mod quiet_panics {
    use std::cell::Cell;
    use std::sync::Once;

    thread_local! {
        static QUIET: Cell<bool> = const { Cell::new(false) };
    }

    static INSTALL: Once = Once::new();

    /// Is this thread quieting its own expected panics? Public so the tests can
    /// assert the property from a DIFFERENT thread, which is the whole claim.
    pub fn quiet_here() -> bool {
        QUIET.try_with(|q| q.get()).unwrap_or(false)
    }

    fn install() {
        INSTALL.call_once(|| {
            let previous = std::panic::take_hook();
            std::panic::set_hook(Box::new(move |info| {
                // `try_with`, not `with`: a panic during thread-local teardown
                // would find the key already destroyed, and panicking inside a
                // panic hook aborts the process.
                if quiet_here() {
                    return;
                }
                previous(info);
            }));
        });
    }

    /// Quiet THIS THREAD's panic messages until the guard is dropped.
    pub struct Quiet {
        was: bool,
    }

    impl Quiet {
        /// Install the delegating hook if it is not installed, and quiet this
        /// thread until the returned guard is dropped.
        pub fn here() -> Quiet {
            install();
            let was = quiet_here();
            QUIET.with(|q| q.set(true));
            Quiet { was }
        }
    }

    impl Drop for Quiet {
        /// Restores the previous value, including while a panic unwinds through
        /// this frame -- which is the case the old code could not handle.
        fn drop(&mut self) {
            let was = self.was;
            let _ = QUIET.try_with(|q| q.set(was));
        }
    }
}

// ---------------- fuzz targets ----------------

/// Transaction JSON deserialization: parse, round-trip, id determinism.
pub fn tx_json(data: &[u8]) {
    if let Ok(tx) = serde_json::from_slice::<Tx>(data) {
        assert_eq!(tx.id(), tx.id(), "tx id is non-deterministic");
        let bytes = serde_json::to_vec(&tx).expect("a parsed tx re-serializes");
        let tx2: Tx = serde_json::from_slice(&bytes).expect("re-serialized tx re-parses");
        assert_eq!(tx, tx2, "tx serialize->deserialize is not identity");
        assert_eq!(tx.id(), tx2.id(), "round-trip changed the tx id");
    }
}

/// Transaction verification: deterministic, and never accepts an invalid tx.
pub fn tx_verify(data: &[u8]) {
    if let Ok(tx) = serde_json::from_slice::<Tx>(data) {
        let r = tx.verify();
        assert_eq!(
            r.is_ok(),
            tx.verify().is_ok(),
            "tx.verify() is non-deterministic"
        );
        if r.is_ok() {
            // Independently reconfirm the acceptance criteria: a tx that verifies
            // must have a positive amount, a well-formed recipient, and a `from`
            // that is exactly the address of its public key.
            assert!(tx.amount > 0, "verify accepted a zero-amount tx");
            assert!(
                is_valid_address(&tx.to),
                "verify accepted a malformed to-address"
            );
            match public_key_from_b64(&tx.public_key_b64) {
                Ok(pk) => assert_eq!(
                    tx.from,
                    address_from_public_key(&pk),
                    "verify accepted a from/public-key mismatch"
                ),
                Err(_) => panic!("verify accepted an unparseable public key"),
            }
        }
    }
}

/// Block JSON deserialization: parse, round-trip, hash/merkle determinism.
pub fn block_json(data: &[u8]) {
    if let Ok(block) = serde_json::from_slice::<Block>(data) {
        assert_eq!(
            block.compute_hash(),
            block.compute_hash(),
            "block hash non-deterministic"
        );
        assert_eq!(
            block.merkle_root(),
            block.merkle_root(),
            "merkle root non-deterministic"
        );
        let bytes = serde_json::to_vec(&block).expect("a parsed block re-serializes");
        let block2: Block = serde_json::from_slice(&bytes).expect("re-serialized block re-parses");
        assert_eq!(
            block, block2,
            "block serialize->deserialize is not identity"
        );
    }
}

/// Block validation: deterministic, and never accepts a block whose hash does
/// not commit its contents or does not meet its own difficulty.
pub fn block_validate(data: &[u8]) {
    if let Ok(block) = serde_json::from_slice::<Block>(data) {
        let ok = block.validate().is_ok();
        assert_eq!(
            ok,
            block.validate().is_ok(),
            "block.validate() non-deterministic"
        );
        if ok {
            assert_eq!(
                block.hash,
                block.compute_hash(),
                "validate accepted a forged hash"
            );
            assert!(
                hash_meets_difficulty(&block.hash, block.difficulty),
                "validate accepted a block that fails its own PoW"
            );
        }
    }
}

/// Merkle proof parsing + verification: deterministic; a tampered root never
/// verifies.
pub fn merkle_proof(data: &[u8]) {
    if let Ok(mut proof) = serde_json::from_slice::<MerkleProof>(data) {
        let v = verify_merkle_proof(&proof);
        assert_eq!(
            v,
            verify_merkle_proof(&proof),
            "merkle verification non-deterministic"
        );
        if v {
            let original = proof.root.clone();
            proof.root = flip_first_hex(&original);
            if proof.root != original {
                assert!(
                    !verify_merkle_proof(&proof),
                    "a forged Merkle root still verified"
                );
            }
        }
    }
}

/// P2P message framing + parsing over arbitrary bytes (honours the size cap).
pub fn p2p_message(data: &[u8]) {
    // Real framing path (read_line_capped + serde): must never panic.
    let _ = crate::p2p::fuzz_frames(data);
    // Direct message parse for good measure.
    let _ = serde_json::from_slice::<crate::p2p::Message>(data);
}

/// Whether `out` DISCLOSED `key`, as opposed to echoing it back: the output
/// contains it and the request did not.
///
/// Shared by [`rpc_route`] and [`explorer_decode`] rather than written out at
/// each call site, so that `tests/rpc_route_echo_triage.rs` exercises the same
/// code the fuzz targets run and not a copy of it. A predicate asserted in one
/// place and re-implemented in another is two predicates.
pub fn key_disclosed(out: &str, url: &str, body: &str, key: &str) -> bool {
    out.contains(key) && !(body.contains(key) || url.contains(key))
}

/// RPC request routing over byte-derived (method, url, body): no panic, valid
/// status, and never leaks the node's private key.
pub fn rpc_route(data: &[u8]) {
    with_rpc_state(|chain, pool, book, wallet| {
        let (method, url, body) = derive_request(data);
        let (status, out) = crate::rpc::route(&method, &url, &body, chain, pool, book, wallet);
        assert!(
            (100..600).contains(&status),
            "route returned an invalid status {status}"
        );
        // DISCLOSURE, NOT ECHO. This assertion used to read
        // `!out.contains(key)`, and run 52980429838 -- the first cargo-fuzz
        // execution this repository has ever had -- made it fire on target
        // `rpc_route` after 59,217 executions. IT WAS NOT A LEAK. An
        // instrumented `contains` feeds its operand into libFuzzer's
        // dictionary, so the fuzzer learned the key's hex from THIS
        // comparison (the run's log shows the 64-hex token arriving as
        // `DE: "b60dc8..."`), wrote it into the request body, and
        // `POST /mining/submit` answered
        //   {"error":"invalid block JSON: invalid type: string \"<hex>\",
        //    expected u64 at line 1 column 67"}
        // because serde_json quotes the offending value. Reproduced in
        // tests/rpc_route_echo_triage.rs, which prints that response.
        //
        // The wallet here is `Wallet::generate()`, so the key is new every
        // process and cannot have come from a corpus: the only way it can be
        // in an input is that it was read out of a comparison in this file.
        //
        // So the check now tests the property it was always meant to test:
        // the key must not appear in the output UNLESS the caller put it in
        // the request. Someone who already holds the key being shown it again
        // is not a disclosure. A real disclosure -- the key in the output
        // when it was never in the request -- still fails here, which is the
        // whole of what this check is for.
        let key = wallet.private_key_hex();
        assert!(
            !key_disclosed(&out, &url, &body, &key),
            "RPC output leaked the node private key, and the request did not contain it"
        );
    });
}

/// Explorer path/form decoding: no panic, escapes injected HTML, no key leak.
pub fn explorer_decode(data: &[u8]) {
    with_rpc_state(|chain, pool, book, wallet| {
        let (method, url, body) = derive_request(data);
        let (_status, html) =
            crate::explorer::render(&method, &url, &body, chain, pool, book, wallet);
        assert!(
            !html.contains("<script>"),
            "explorer emitted an unescaped <script> tag"
        );
        // Same distinction as `rpc_route` above, and for the same reason:
        // the explorer renders the request it was given, so a key the caller
        // supplied can come back in an error or an echoed parameter without
        // anything having been disclosed. A key in the page that was never in
        // the request still fails.
        let key = wallet.private_key_hex();
        assert!(
            !key_disclosed(&html, &url, &body, &key),
            "explorer leaked the node private key, and the request did not contain it"
        );
    });
}

/// Wallet JSON loading over arbitrary bytes: no panic; a load that succeeds
/// yields a self-consistent wallet.
pub fn wallet_json(data: &[u8]) {
    let path = scratch_file("wallet", data);
    if let Ok(w) = Wallet::load_from_file(&path) {
        assert!(
            is_valid_address(&w.address()),
            "loaded wallet has an invalid address"
        );
        // A loaded wallet must re-derive to the same address (integrity).
        assert_eq!(
            w.address(),
            w.to_json().address,
            "wallet address mismatch after load"
        );
    }
    let _ = std::fs::remove_file(&path);
}

/// chain.json loading over arbitrary bytes: no panic; any chain that loads is
/// genesis-consistent and within the supply cap.
pub fn chain_json(data: &[u8]) {
    let dir = scratch_dir("chain");
    let _ = std::fs::write(dir.join("chain.json"), data);
    if let Ok(chain) = Chain::load_on_network(&dir, Network::Testnet) {
        assert!(
            chain.total_supply() <= crate::MAX_SUPPLY_STARDUST,
            "a loaded chain exceeds the supply cap"
        );
        // The genesis must match the network's canonical genesis.
        assert_eq!(
            chain.blocks()[0].hash,
            Block::genesis_for(Network::Testnet).hash,
            "a loaded chain has a foreign genesis"
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// index.json recovery over arbitrary bytes: a valid chain with a corrupt index
/// still loads and rebuilds an index equal to a full rebuild.
pub fn index_recovery(data: &[u8]) {
    let dir = scratch_dir("index");
    // A small, genuinely valid chain.
    let mut chain = Chain::load_on_network(&dir, Network::Testnet).expect("fresh chain");
    let miner = Wallet::generate();
    let mut pool = Mempool::new();
    for _ in 0..2 {
        crate::miner::mine_next_block(&mut chain, &mut pool, &miner.address(), 1000).unwrap();
    }
    let (want_supply, want_bal) = (chain.total_supply(), chain.balance(&miner.address()));
    drop(chain);
    // Corrupt the index with arbitrary bytes, then reload.
    let _ = std::fs::write(dir.join("index.json"), data);
    let reloaded = Chain::load_on_network(&dir, Network::Testnet)
        .expect("a valid chain must load despite a corrupt index");
    assert_eq!(
        reloaded.total_supply(),
        want_supply,
        "index recovery changed supply"
    );
    assert_eq!(
        reloaded.balance(&miner.address()),
        want_bal,
        "index recovery changed a balance"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// Pool share parsing/validation at the node boundary: parse the share block and
/// check it can never be accepted unless its PoW is genuinely valid.
pub fn pool_share(data: &[u8]) {
    if let Ok(block) = serde_json::from_slice::<Block>(data) {
        // The node re-validates every share that claims to be a block. Confirm the
        // security-critical invariant it enforces: a block only counts if its hash
        // commits its contents and meets its stated difficulty.
        if block.validate().is_ok() {
            assert_eq!(
                block.hash,
                block.compute_hash(),
                "pool share bypassed hash commitment"
            );
            assert!(
                hash_meets_difficulty(&block.hash, block.difficulty),
                "pool share bypassed PoW difficulty"
            );
        }
    }
}

/// Mining-template parsing: JSON robustness of the template shape (no panic),
/// and any embedded block round-trips.
pub fn mining_template(data: &[u8]) {
    // Templates are JSON objects; parsing arbitrary bytes must not panic.
    let _ = serde_json::from_slice::<serde_json::Value>(data);
    // If the bytes encode a block (a submission), it must round-trip losslessly.
    if let Ok(block) = serde_json::from_slice::<Block>(data) {
        let bytes = serde_json::to_vec(&block).unwrap();
        let block2: Block = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(block.hash, block2.hash, "block round-trip changed the hash");
    }
}

/// VeltrisHash input parsing + parameter validation: fixed-size input derived
/// from bytes with SAFE (bounded) params; the hash is deterministic. Params are
/// clamped to an aligned, small range so the fuzzer never OOMs — production
/// params come from network config, not the wire.
pub fn veltrishash_input(data: &[u8]) {
    let input = derive_vh_input(data);
    // Bounded, ACCESS_BYTES-aligned scratchpad in [1, 64] blocks; iterations [1,32].
    let blocks = 1 + (byte_at(data, 32) as usize % 64);
    let scratchpad_bytes = blocks * ACCESS_BYTES;
    let iterations = 1 + (byte_at(data, 33) as u32 % 32);
    let params = VeltrisHashParams::new(scratchpad_bytes, iterations);
    let a = veltris_hash(&input, &params);
    let b = veltris_hash(&input, &params);
    assert_eq!(a, b, "VeltrisHash is non-deterministic for identical input");
}

// ---------------- registry ----------------

/// One fuzz target: its name, body, and whether it is a pure function whose
/// output must be identical across two runs of the same input.
pub struct Target {
    pub name: &'static str,
    pub run: fn(&[u8]),
    /// Pure targets are double-run by the smoke driver to check determinism.
    pub deterministic: bool,
}

/// Every fuzz target, in a stable order.
pub fn targets() -> Vec<Target> {
    vec![
        Target {
            name: "tx_json",
            run: tx_json,
            deterministic: true,
        },
        Target {
            name: "tx_verify",
            run: tx_verify,
            deterministic: true,
        },
        Target {
            name: "block_json",
            run: block_json,
            deterministic: true,
        },
        Target {
            name: "block_validate",
            run: block_validate,
            deterministic: true,
        },
        Target {
            name: "merkle_proof",
            run: merkle_proof,
            deterministic: true,
        },
        Target {
            name: "p2p_message",
            run: p2p_message,
            deterministic: true,
        },
        Target {
            name: "rpc_route",
            run: rpc_route,
            deterministic: false,
        },
        Target {
            name: "explorer_decode",
            run: explorer_decode,
            deterministic: false,
        },
        Target {
            name: "wallet_json",
            run: wallet_json,
            deterministic: false,
        },
        Target {
            name: "chain_json",
            run: chain_json,
            deterministic: false,
        },
        Target {
            name: "index_recovery",
            run: index_recovery,
            deterministic: false,
        },
        Target {
            name: "pool_share",
            run: pool_share,
            deterministic: true,
        },
        Target {
            name: "mining_template",
            run: mining_template,
            deterministic: true,
        },
        Target {
            name: "veltrishash_input",
            run: veltrishash_input,
            deterministic: true,
        },
    ]
}

/// Every target: the fourteen of [`targets`] (the set Mainnet-Criteria M-20
/// names, unchanged), then the shipped-stack targets of [`shipped::targets`].
pub fn all_targets() -> Vec<Target> {
    let mut all = targets();
    all.extend(shipped::targets());
    all
}

/// The seed corpus for the target `name`: a shipped-stack target's own seeds,
/// or the shared [`corpus::seeds`] for every other target.
pub fn seeds_for(name: &str) -> Vec<(&'static str, Vec<u8>)> {
    shipped::seeds(name).unwrap_or_else(corpus::seeds)
}

// ---------------- seed corpus ----------------

/// Representative seed inputs, tagged by category, used to seed fuzz corpora and
/// the smoke driver.
pub mod corpus {
    use super::*;

    /// (category, bytes) seed inputs spanning valid, invalid, malformed, and
    /// oversized cases.
    pub fn seeds() -> Vec<(&'static str, Vec<u8>)> {
        let mut out: Vec<(&'static str, Vec<u8>)> = Vec::new();

        // A valid signed transaction.
        let w = deterministic_wallet(1);
        let to = deterministic_wallet(2).address();
        let mut tx = Tx::new_unsigned(w.address(), to, 1000, 10, 0);
        tx.sign(&w);
        out.push(("valid_tx", serde_json::to_vec(&tx).unwrap()));

        // A transaction with an invalid signature.
        let mut bad = tx.clone();
        bad.signature_b64 = "AAAA".to_string();
        out.push(("invalid_sig_tx", serde_json::to_vec(&bad).unwrap()));

        // A valid block (genesis) and an invalid-PoW block.
        let genesis = Block::genesis_for(Network::Testnet);
        out.push(("valid_block", serde_json::to_vec(&genesis).unwrap()));
        let mut bad_block = genesis.clone();
        bad_block.hash = "f".repeat(64); // fails PoW + hash commitment
        out.push(("invalid_pow_block", serde_json::to_vec(&bad_block).unwrap()));

        // Malformed JSON and oversized payloads.
        out.push(("malformed_json", b"{not : valid, json]".to_vec()));
        out.push(("empty", Vec::new()));
        out.push(("oversized", vec![b'a'; 200_000]));

        // A valid and a forged Merkle proof.
        let leaves = vec![tx.id(), deterministic_wallet(3).address()];
        let root = crate::types::merkle_root_of(&leaves);
        let path = crate::types::merkle_proof_of(&leaves, 0);
        let proof = MerkleProof {
            txid: leaves[0].clone(),
            block_hash: "0".repeat(64),
            block_height: 1,
            proof_path: path,
            root,
        };
        out.push(("valid_merkle", serde_json::to_vec(&proof).unwrap()));
        let mut forged = proof.clone();
        forged.root = "0".repeat(64);
        out.push(("forged_merkle", serde_json::to_vec(&forged).unwrap()));

        // A cross-network identity (devnet block offered where testnet is expected).
        let dev_genesis = Block::genesis_for(Network::Devnet);
        out.push((
            "cross_network_block",
            serde_json::to_vec(&dev_genesis).unwrap(),
        ));

        // Corrupt wallet / chain / index examples.
        out.push(("corrupt_wallet", b"{\"private_key\":\"zz\"}".to_vec()));
        out.push((
            "corrupt_chain",
            b"[{\"height\":0,\"garbage\":true}]".to_vec(),
        ));
        out.push(("corrupt_index", b"\x00\x01\x02not-an-index".to_vec()));

        // A P2P message and a huge one.
        out.push(("p2p_gettip", b"{\"GetTip\":null}\n".to_vec()));

        out
    }

    /// A deterministic wallet from a fixed seed, so corpora are reproducible.
    fn deterministic_wallet(seed: u8) -> Wallet {
        let hex: String = std::iter::repeat(format!("{seed:02x}")).take(32).collect();
        Wallet::from_private_hex(&hex[..64]).expect("32-byte private hex is a valid key")
    }
}

// ---------------- deterministic smoke driver ----------------

/// The result of smoke-fuzzing one target.
pub struct SmokeReport {
    pub target: String,
    pub executions: u64,
    /// (hex input, panic message) for each property violation / crash found.
    pub failures: Vec<(String, String)>,
}

/// Run `iterations` deterministic, seeded mutations against `target` (plus the
/// seed corpus). Panics inside a target are caught and recorded, not propagated,
/// so one crash does not stop the sweep.
pub fn smoke_target(target: &Target, seed: u64, iterations: u64) -> SmokeReport {
    let mut rng = SplitMix(seed ^ fnv(target.name));
    let seeds: Vec<Vec<u8>> = seeds_for(target.name).into_iter().map(|(_, b)| b).collect();
    let mut executions = 0u64;
    let mut failures = Vec::new();

    let run_once = |input: &[u8], failures: &mut Vec<(String, String)>| {
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            (target.run)(input);
            if target.deterministic {
                (target.run)(input); // second run must also not panic (determinism)
            }
        }));
        if let Err(e) = outcome {
            let msg = panic_message(e.as_ref());
            failures.push((hex::encode(input), msg));
        }
    };

    // 1. Every seed input.
    for s in &seeds {
        run_once(s, &mut failures);
        executions += 1;
    }
    // 2. Seeded mutations of the corpus.
    for _ in 0..iterations {
        let base = &seeds[(rng.next() as usize) % seeds.len()];
        let input = mutate(&mut rng, base);
        run_once(&input, &mut failures);
        executions += 1;
    }

    SmokeReport {
        target: target.name.to_string(),
        executions,
        failures,
    }
}

/// Mutate `base` with a seeded strategy: bit flips, truncation, growth, splices,
/// and random bytes.
fn mutate(rng: &mut SplitMix, base: &[u8]) -> Vec<u8> {
    let mut out = base.to_vec();
    match rng.next() % 6 {
        0 if !out.is_empty() => {
            let i = (rng.next() as usize) % out.len();
            out[i] ^= 1 << (rng.next() % 8);
        }
        1 if !out.is_empty() => {
            let cut = (rng.next() as usize) % out.len();
            out.truncate(cut);
        }
        2 => {
            let n = (rng.next() % 64) as usize;
            for _ in 0..n {
                out.push((rng.next() & 0xff) as u8);
            }
        }
        3 if !out.is_empty() => {
            let i = (rng.next() as usize) % out.len();
            out[i] = (rng.next() & 0xff) as u8;
        }
        4 => {
            // Splice in a chunk of random bytes at a random position.
            let n = (rng.next() % 32) as usize;
            let pos = if out.is_empty() {
                0
            } else {
                (rng.next() as usize) % out.len()
            };
            let chunk: Vec<u8> = (0..n).map(|_| (rng.next() & 0xff) as u8).collect();
            out.splice(pos..pos, chunk);
        }
        _ => {
            // Wholly random small input.
            let n = (rng.next() % 128) as usize;
            out = (0..n).map(|_| (rng.next() & 0xff) as u8).collect();
        }
    }
    out
}

// ---------------- shared RPC/explorer state (cheap reuse) ----------------

thread_local! {
    static RPC_STATE: RefCell<Option<RpcState>> = const { RefCell::new(None) };
}

struct RpcState {
    chain: Mutex<Chain>,
    pool: Mutex<Mempool>,
    book: Mutex<PeerBook>,
    wallet: Wallet,
}

/// Run `f` against a lazily-built, reused node state (one funded block), so RPC
/// and explorer targets do not rebuild a chain per execution.
fn with_rpc_state<F: FnOnce(&Mutex<Chain>, &Mutex<Mempool>, &Mutex<PeerBook>, &Wallet)>(f: F) {
    RPC_STATE.with(|cell| {
        if cell.borrow().is_none() {
            let dir = scratch_dir("rpcstate");
            let mut chain = Chain::load_on_network(&dir, Network::Testnet).unwrap();
            let wallet = Wallet::generate();
            let mut pool = Mempool::new();
            crate::miner::mine_next_block(&mut chain, &mut pool, &wallet.address(), 1000).unwrap();
            let book = PeerBook::load(&dir).unwrap();
            *cell.borrow_mut() = Some(RpcState {
                chain: Mutex::new(chain),
                pool: Mutex::new(pool),
                book: Mutex::new(book),
                wallet,
            });
        }
        let borrow = cell.borrow();
        let s = borrow.as_ref().unwrap();
        f(&s.chain, &s.pool, &s.book, &s.wallet);
    });
}

// ---------------- byte helpers ----------------

fn byte_at(data: &[u8], i: usize) -> u8 {
    data.get(i).copied().unwrap_or(0)
}

/// Derive (method, url, body) from bytes: a leading byte picks the method + a
/// route template, the rest becomes the body, and some bytes flow into the path.
fn derive_request(data: &[u8]) -> (String, String, String) {
    let sel = byte_at(data, 0);
    let method = if sel & 1 == 0 { "GET" } else { "POST" };
    let routes = [
        "/health",
        "/tip",
        "/supply",
        "/stats",
        "/mempool",
        "/peers",
        "/wallet",
        "/balance/",
        "/address/",
        "/block/",
        "/tx/",
        "/tx_proof/",
        "/mining/template",
        "/mining/submit",
        "/wallet/send",
        "/ready",
    ];
    let base = routes[(sel as usize >> 1) % routes.len()];
    // Append a fragment of the input to path routes that take a parameter.
    let tail: String = data
        .iter()
        .skip(1)
        .take(24)
        .map(|b| (b % 26 + b'a') as char)
        .collect();
    let url = if base.ends_with('/') {
        format!("{base}{tail}")
    } else {
        base.to_string()
    };
    let body = String::from_utf8_lossy(data).into_owned();
    (method.to_string(), url, body)
}

/// A VeltrisHashInput with every field filled from the bytes.
fn derive_vh_input(data: &[u8]) -> VeltrisHashInput {
    let mut prev = [0u8; 32];
    let mut merkle = [0u8; 32];
    for i in 0..32 {
        prev[i] = byte_at(data, i);
        merkle[i] = byte_at(data, 32 + i);
    }
    VeltrisHashInput {
        network_magic: u32::from_le_bytes([
            byte_at(data, 64),
            byte_at(data, 65),
            byte_at(data, 66),
            byte_at(data, 67),
        ]),
        height: u64::from_le_bytes([
            byte_at(data, 68),
            byte_at(data, 69),
            byte_at(data, 70),
            byte_at(data, 71),
            byte_at(data, 72),
            byte_at(data, 73),
            byte_at(data, 74),
            byte_at(data, 75),
        ]),
        prev_hash: prev,
        merkle_root: merkle,
        timestamp: byte_at(data, 76) as u64,
        nonce: byte_at(data, 77) as u64,
    }
}

fn flip_first_hex(s: &str) -> String {
    let mut chars: Vec<char> = s.chars().collect();
    if let Some(c) = chars.first_mut() {
        *c = if *c == '0' { '1' } else { '0' };
    }
    chars.into_iter().collect()
}

/// ONE DIRECTORY PER PROCESS, TAG AND THREAD, EMPTIED RATHER THAN ACCUMULATED.
///
/// This used to append a monotonic counter, so every execution created a new
/// directory and none was ever removed. The `remove_dir_all` below could then
/// never match anything, because the path had not existed before. At a few
/// thousand executions that is invisible. At ten million it is not: on
/// 2027-01-01 both `wallet_json` shards of the M-20 fuzz run died at about 32
/// minutes with
///
/// ```text
/// create scratch dir: Os { code: 28, kind: StorageFull }
/// ```
///
/// after 10,185,603 executions — the runner's disk, filled by this function.
/// The defect was in the harness, not in anything it was testing, and the cost
/// was a quarter of a CPU-week of fuzzing that proved nothing.
///
/// Dropping the counter makes the existing removal load-bearing: the path is
/// now the same every time, so each execution starts from an empty directory
/// and disk use is bounded by one directory per tag. Isolation between
/// executions is unchanged — that came from emptying the directory, never from
/// giving it a new name.
///
/// AND THE THREAD IS PART OF THE PATH, WHICH THE FIRST VERSION OF THIS GOT
/// WRONG. The note here used to say the change was safe "because each tag is
/// used by exactly one target and once per execution". That is true per THREAD,
/// and the process id is not a thread. `cargo test` runs test functions in
/// parallel threads of one process, and two of them drive every fuzz target --
/// `hostile_input_never_panics_any_parser` and
/// `explicitly_hostile_payloads_are_handled_safely`. With only the pid in the
/// name, one thread's `remove_dir_all` deleted the directory the other was
/// mining into, and `index_recovery` panicked on
///
/// ```text
/// called `Result::unwrap()` on an `Err` value: Io(Os { code: 2, kind: NotFound })
/// ```
///
/// reported by CI run 53150432140. Keying on the thread as well keeps the disk
/// bound -- one directory per tag per live thread, each emptied on reuse, none
/// accumulating per execution -- and removes the collision. A second live
/// directory under one tag within one execution of one thread would still
/// collide, so a new caller still needs a new tag.
fn scratch_dir(tag: &str) -> std::path::PathBuf {
    // `ThreadId`'s `Debug` is `ThreadId(3)`; only the alphanumerics are kept, so
    // the path stays a plain name on every platform.
    let thread: String = format!("{:?}", std::thread::current().id())
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect();
    let dir = std::env::temp_dir().join(format!("vltr_fuzz_{tag}_{}_{thread}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create scratch dir");
    dir
}

fn scratch_file(tag: &str, data: &[u8]) -> std::path::PathBuf {
    let dir = scratch_dir(tag);
    let path = dir.join("input.json");
    let _ = std::fs::write(&path, data);
    path
}

// ---------------- misc ----------------

struct SplitMix(u64);
impl SplitMix {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
}

fn fnv(s: &str) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for b in s.bytes() {
        hash ^= b as u64;
        hash = hash.wrapping_mul(0x100_0000_01b3);
    }
    hash
}

fn panic_message(e: &(dyn std::any::Any + Send)) -> String {
    if let Some(s) = e.downcast_ref::<&str>() {
        (*s).to_string()
    } else if let Some(s) = e.downcast_ref::<String>() {
        s.clone()
    } else {
        "unknown panic".to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every fuzz target survives a deterministic smoke sweep with no crashes or
    /// property violations. This is the Windows-runnable equivalent of a short
    /// libFuzzer run and doubles as a regression gate.
    #[test]
    fn smoke_all_targets_clean() {
        // Silence intentional-panic noise from caught property checks (there
        // should be none, but keep the test output clean either way) -- ON THIS
        // THREAD ONLY. See `quiet_panics` for what the previous four lines
        // cost every test that happened to be running beside this one.
        let _quiet = crate::fuzz::quiet_panics::Quiet::here();
        let mut total_failures = Vec::new();
        for target in targets() {
            let report = smoke_target(&target, 0xC0FFEE, 40);
            assert!(report.executions > 0);
            for (input, msg) in report.failures {
                total_failures.push(format!("{}: {msg} (input={input})", target.name));
            }
        }
        assert!(
            total_failures.is_empty(),
            "fuzz smoke found property violations:\n{}",
            total_failures.join("\n")
        );
    }

    /// PH901: QUIETING ONE THREAD DOES NOT QUIET ANOTHER.
    ///
    /// The property the old code did not have. It installed an empty
    /// process-global hook, so every thread was quiet for as long as the test
    /// ran -- and cycle 14's only Rust failure was a test that named itself and
    /// gave no reason because of it.
    ///
    /// WHAT THIS DOES AND DOES NOT MEASURE. It asserts the thread-locality of
    /// the flag the installed hook consults, from a second thread, while the
    /// first holds its guard. It does not capture the process's panic OUTPUT --
    /// a test cannot read the harness's own stderr handling from inside it --
    /// so the end-to-end demonstration lives in `evidence/58-hookproof` (the
    /// old behaviour) and `evidence/61-hookfix` (this one), which are
    /// dependency-free programs a reviewer can run without this crate.
    #[test]
    fn ph901_quieting_one_thread_does_not_quiet_another() {
        use std::sync::mpsc;
        assert!(
            !quiet_panics::quiet_here(),
            "CONTROL: a thread that has asked for nothing must start loud"
        );
        let (ready_tx, ready_rx) = mpsc::channel::<()>();
        let (release_tx, release_rx) = mpsc::channel::<()>();
        let other = std::thread::spawn(move || {
            let _quiet = quiet_panics::Quiet::here();
            let quiet_on_its_own_thread = quiet_panics::quiet_here();
            ready_tx.send(()).expect("the test thread is waiting");
            release_rx.recv().expect("the test thread releases this");
            quiet_on_its_own_thread
        });
        ready_rx
            .recv()
            .expect("the other thread signals when it is quiet");
        // THE CLAIM, made while the other thread is definitely holding its
        // guard: this thread is unaffected.
        assert!(
            !quiet_panics::quiet_here(),
            "a thread quieting its own expected panics must not suppress another              thread's -- that is the whole of the cycle-14 finding"
        );
        release_tx.send(()).expect("the other thread is waiting");
        assert!(
            other.join().expect("the other thread must not fail"),
            "CONTROL: the guard must really have taken effect on its own thread, or              the assertion above passes because nothing happened"
        );
    }

    /// PH902: THE GUARD IS RESTORED WHILE A PANIC UNWINDS THROUGH IT.
    ///
    /// The second half of the defect, in the same four lines: the old form's
    /// `set_hook(hook)` was a statement AFTER the work, so a panic in the work
    /// skipped it and left the empty hook installed for the rest of the
    /// process. A `Drop` cannot be skipped that way.
    #[test]
    fn ph902_the_guard_is_restored_while_a_panic_unwinds_through_it() {
        assert!(
            !quiet_panics::quiet_here(),
            "CONTROL: this thread starts loud"
        );
        let caught = std::panic::catch_unwind(|| {
            let _quiet = quiet_panics::Quiet::here();
            assert!(
                quiet_panics::quiet_here(),
                "CONTROL: the guard must be in effect before the panic"
            );
            panic!("deliberate, and quieted on this thread only");
        });
        assert!(
            caught.is_err(),
            "CONTROL: the panic must really have happened, or nothing unwound"
        );
        assert!(
            !quiet_panics::quiet_here(),
            "the guard's Drop must run while the stack unwinds"
        );
    }

    /// [`targets`] is exactly the fourteen M-20 targets, in their order; the
    /// shipped-stack targets are added beside them, never in place of them.
    #[test]
    fn m20_registry_is_unchanged() {
        let names: Vec<&str> = targets().iter().map(|t| t.name).collect();
        assert_eq!(
            names,
            [
                "tx_json",
                "tx_verify",
                "block_json",
                "block_validate",
                "merkle_proof",
                "p2p_message",
                "rpc_route",
                "explorer_decode",
                "wallet_json",
                "chain_json",
                "index_recovery",
                "pool_share",
                "mining_template",
                "veltrishash_input",
            ]
        );
        let all: Vec<&str> = all_targets().iter().map(|t| t.name).collect();
        assert_eq!(&all[..14], &names[..]);
        assert_eq!(all.len(), 14 + shipped::targets().len());
        let unique: std::collections::HashSet<&str> = all.iter().copied().collect();
        assert_eq!(unique.len(), all.len(), "target names must be unique");
    }

    /// The seed corpus is non-empty and spans the required categories.
    #[test]
    fn corpus_covers_categories() {
        let seeds = corpus::seeds();
        for want in [
            "valid_tx",
            "invalid_sig_tx",
            "valid_block",
            "invalid_pow_block",
            "malformed_json",
            "oversized",
            "valid_merkle",
            "forged_merkle",
            "cross_network_block",
            "corrupt_wallet",
            "corrupt_chain",
            "corrupt_index",
        ] {
            assert!(
                seeds.iter().any(|(cat, _)| *cat == want),
                "missing corpus category {want}"
            );
        }
    }
}
