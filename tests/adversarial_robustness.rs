//! Adversarial robustness regression tests (Phase 78).
//!
//! These tests attack the node with hostile input and corrupted state and assert
//! that it fails *safely*: no panic, no silent acceptance of corruption, and —
//! critically — **no state mutation from a rejected operation**.
//!
//! They deliberately do not duplicate the existing adversarial coverage:
//!   * `src/fuzz.rs` + the `fuzz-smoke` binary already define 14 fuzz targets,
//!   * `attack-sim` already runs 7 adversarial scenarios,
//!   * `src/p2p.rs`, `src/storage_v2.rs` and `tests/fault_injection.rs` already
//!     cover garbage on the wire, connection caps, torn tails, and corruption.
//!
//! What is new here:
//!   1. The fuzz corpus is executed as part of `cargo test` (previously it only
//!      ran via the separate `fuzz-smoke` binary, so a regression could land
//!      without CI's normal test run noticing).
//!   2. "A rejected operation must not mutate state" is asserted explicitly for
//!      blocks, transactions, and forged signatures.
//!   3. Recovery from a damaged store is asserted to be *repeatable* — the same
//!      damaged input must produce the same result every time.
//!
//! All tests are pure library tests: no sockets, no fixed ports, no network,
//! no child processes, and no wall-clock dependence. Safe to run in parallel.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use veltris::chain::{Chain, StorageFormat};
use veltris::mempool::Mempool;
use veltris::network::Network;
use veltris::types::{Block, Tx, block_reward_stardust};
use veltris::wallet::Wallet;

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn temp_dir(tag: &str) -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let dir = std::env::temp_dir().join(format!(
        "vltr_adversarial_{}_{}_{}",
        tag,
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn fresh_chain(tag: &str) -> (Chain, PathBuf) {
    let dir = temp_dir(tag);
    let chain = Chain::load_on_network(&dir, Network::Testnet).unwrap();
    (chain, dir)
}

fn mine_next(chain: &Chain, miner: &Wallet, txs: Vec<Tx>) -> Block {
    let height = chain.tip().height + 1;
    let fees: u64 = txs.iter().map(|tx| tx.fee).sum();
    let mut all = vec![Tx::coinbase(miner.address(), height, fees)];
    all.extend(txs);
    Block::mine_with_pow(
        height,
        chain.tip().hash.clone(),
        all,
        chain.next_difficulty(),
        chain.network().pow_algorithm(),
    )
}

fn signed(from: &Wallet, to: &Wallet, amount: u64, fee: u64, nonce: u64) -> Tx {
    let mut tx = Tx::new_unsigned(from.address(), to.address(), amount, fee, nonce);
    tx.sign(from);
    tx
}

/// Fund `w` by mining one block to it. Returns the reward.
fn fund(chain: &mut Chain, w: &Wallet) -> u64 {
    let block = mine_next(chain, w, vec![]);
    let height = block.height;
    chain.add_block(block).unwrap();
    block_reward_stardust(height)
}

/// A comparable snapshot of consensus-visible chain state.
#[derive(Debug, PartialEq, Eq)]
struct StateSnapshot {
    height: u64,
    tip_hash: String,
    total_work: u128,
    total_supply: u64,
    balances: Vec<(String, u64)>,
    nonces: Vec<(String, u64)>,
}

fn snapshot(chain: &Chain, addrs: &[String]) -> StateSnapshot {
    StateSnapshot {
        height: chain.tip().height,
        tip_hash: chain.tip().hash.clone(),
        total_work: chain.total_work(),
        total_supply: chain.total_supply(),
        balances: addrs
            .iter()
            .map(|a| (a.clone(), chain.balance(a)))
            .collect(),
        nonces: addrs
            .iter()
            .map(|a| (a.clone(), chain.account_nonce(a)))
            .collect(),
    }
}

fn cleanup(dir: PathBuf) {
    let _ = std::fs::remove_dir_all(dir);
}

// ---------------------------------------------------------------------------
// 1. Hostile input must never panic a parser
// ---------------------------------------------------------------------------

/// Runs every registered fuzz target over its seed corpus plus deterministic
/// seeded mutations, and asserts nothing panicked.
///
/// The `fuzz-smoke` binary does this too, but it is a *separate* binary that
/// `cargo test` never invokes. Wiring it in here means a newly introduced panic
/// on hostile input fails the normal test run.
#[test]
fn hostile_input_never_panics_any_parser() {
    let targets = veltris::fuzz::targets();
    assert!(!targets.is_empty(), "the fuzz registry must not be empty");

    let mut total_executions = 0u64;
    let mut all_failures = Vec::new();

    for target in &targets {
        // Fixed seed => fully deterministic; identical on every run and machine.
        let report = veltris::fuzz::smoke_target(target, 0xA5A5_0078, 96);
        total_executions += report.executions;
        for (input_hex, message) in report.failures {
            all_failures.push(format!(
                "target `{}` panicked on input 0x{input_hex}: {message}",
                target.name
            ));
        }
    }

    assert!(
        all_failures.is_empty(),
        "hostile input caused {} panic(s):\n{}",
        all_failures.len(),
        all_failures.join("\n")
    );
    assert!(
        total_executions > 0,
        "the sweep must actually execute inputs"
    );
}

/// Explicit hostile payloads that a remote peer or HTTP client could send:
/// path traversal, script injection, control bytes, and invalid UTF-8. These
/// must be rejected as data, never executed or panicked on.
#[test]
fn explicitly_hostile_payloads_are_handled_safely() {
    let hostile: Vec<Vec<u8>> = vec![
        b"../../../../etc/passwd".to_vec(),
        b"..\\..\\..\\windows\\system32\\config\\sam".to_vec(),
        b"<script>alert('xss')</script>".to_vec(),
        b"'; DROP TABLE blocks;--".to_vec(),
        b"%00%00%00".to_vec(),
        b"\x00\x01\x02\x03\xff\xfe".to_vec(),
        vec![0xff, 0xfe, 0xfd], // invalid UTF-8
        vec![b'{'; 4096],       // deeply unbalanced JSON
        vec![b'['; 4096],
        b"{\"amount\":-1}".to_vec(),
        b"{\"amount\":99999999999999999999999999}".to_vec(),
        Vec::new(), // empty input
    ];

    // Every target must survive every hostile payload without panicking.
    for target in veltris::fuzz::targets() {
        for payload in &hostile {
            let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                (target.run)(payload);
            }));
            assert!(
                outcome.is_ok(),
                "target `{}` panicked on hostile payload {:?}",
                target.name,
                String::from_utf8_lossy(payload)
            );
        }
    }
}

// ---------------------------------------------------------------------------
// 2. A rejected operation must not mutate state
// ---------------------------------------------------------------------------

/// Rejecting a block must leave chain state byte-for-byte unchanged: height,
/// tip, cumulative work, supply, balances, and nonces.
#[test]
fn rejected_blocks_do_not_mutate_chain_state() {
    let (mut chain, dir) = fresh_chain("rejblock");
    let a = Wallet::generate();
    let miner = Wallet::generate();
    let balance = fund(&mut chain, &a);
    let addrs = vec![a.address(), miner.address()];

    let before = snapshot(&chain, &addrs);

    // A battery of invalid blocks, each rejected for a different reason.
    let mut bad_blocks: Vec<Block> = Vec::new();

    // Wrong height.
    bad_blocks.push(Block::mine_with_pow(
        chain.tip().height + 5,
        chain.tip().hash.clone(),
        vec![Tx::coinbase(miner.address(), chain.tip().height + 5, 0)],
        chain.next_difficulty(),
        chain.network().pow_algorithm(),
    ));

    // Wrong prev_hash.
    bad_blocks.push(Block::mine_with_pow(
        chain.tip().height + 1,
        "0".repeat(64),
        vec![Tx::coinbase(miner.address(), chain.tip().height + 1, 0)],
        chain.next_difficulty(),
        chain.network().pow_algorithm(),
    ));

    // Overspend.
    bad_blocks.push(mine_next(
        &chain,
        &miner,
        vec![signed(&a, &miner, balance * 10, 0, 0)],
    ));

    // Over-paying coinbase.
    let mut greedy = Tx::coinbase(miner.address(), chain.tip().height + 1, 0);
    greedy.amount += 1_000;
    bad_blocks.push(Block::mine_with_pow(
        chain.tip().height + 1,
        chain.tip().hash.clone(),
        vec![greedy],
        chain.next_difficulty(),
        chain.network().pow_algorithm(),
    ));

    // Tampered hash (broken proof of work).
    let mut tampered = mine_next(&chain, &miner, vec![]);
    tampered.hash = "0".repeat(64);
    bad_blocks.push(tampered);

    for (i, block) in bad_blocks.into_iter().enumerate() {
        assert!(
            chain.validate_next_block(&block).is_err(),
            "bad block #{i} must be rejected"
        );
        assert!(
            chain.add_block(block).is_err(),
            "bad block #{i} must not be applied"
        );
        assert_eq!(
            snapshot(&chain, &addrs),
            before,
            "chain state must be unchanged after rejecting bad block #{i}"
        );
    }

    // And the chain still works afterwards.
    let good = mine_next(&chain, &miner, vec![]);
    chain.add_block(good).expect("a valid block still applies");
    cleanup(dir);
}

/// Rejecting a transaction must not mutate the mempool or the sender's nonce.
#[test]
fn rejected_transactions_do_not_mutate_mempool_state() {
    let (mut chain, dir) = fresh_chain("rejtx");
    let a = Wallet::generate();
    let b = Wallet::generate();
    let balance = fund(&mut chain, &a);

    let mut pool = Mempool::new();
    let before_count = pool.pending_count();
    let before_nonce = chain.account_nonce(&a.address());
    let before_pending = pool.pending_balance(&a.address());

    // Each of these must be refused.
    let bad: Vec<Tx> = vec![
        signed(&a, &b, balance * 100, 0, 0), // overspend
        signed(&a, &b, 1_000, 0, 7),         // nonce gap
        signed(&a, &b, 0, 0, 0),             // zero amount
        {
            // forged signature: signed by `b`, claims to be from `a`
            let mut tx = Tx::new_unsigned(a.address(), b.address(), 1_000, 0, 0);
            tx.sign(&b);
            tx
        },
        {
            // tampered after signing
            let mut tx = signed(&a, &b, 1_000, 0, 0);
            tx.amount = 999_999;
            tx
        },
    ];

    for (i, tx) in bad.into_iter().enumerate() {
        assert!(
            pool.add_tx(tx, &chain).is_err(),
            "bad tx #{i} must be refused by the mempool"
        );
        assert_eq!(
            pool.pending_count(),
            before_count,
            "mempool must be unchanged after refusing tx #{i}"
        );
        assert_eq!(
            pool.pending_balance(&a.address()),
            before_pending,
            "pending balance must be unchanged after refusing tx #{i}"
        );
        assert_eq!(
            chain.account_nonce(&a.address()),
            before_nonce,
            "a refused tx must never advance the sender's nonce"
        );
    }

    // A valid tx is still accepted afterwards.
    pool.add_tx(signed(&a, &b, 1_000, 0, 0), &chain)
        .expect("a valid tx is still accepted after refusals");
    assert_eq!(pool.pending_count(), before_count + 1);
    cleanup(dir);
}

/// A forged signature cannot move funds: swapping in another key's public key
/// invalidates the transaction, and balances are untouched.
#[test]
fn forged_signature_cannot_move_funds() {
    let (mut chain, dir) = fresh_chain("forged");
    let victim = Wallet::generate();
    let attacker = Wallet::generate();
    let miner = Wallet::generate();
    let balance = fund(&mut chain, &victim);
    let addrs = vec![victim.address(), attacker.address()];
    let before = snapshot(&chain, &addrs);

    // The attacker builds a transfer *from the victim* and signs it themselves,
    // then swaps in their own public key to try to make it verify.
    let mut forged = Tx::new_unsigned(victim.address(), attacker.address(), balance, 0, 0);
    forged.sign(&attacker);

    assert!(
        forged.verify().is_err(),
        "a forged transfer must not verify"
    );

    let block = mine_next(&chain, &miner, vec![forged]);
    assert!(
        chain.validate_next_block(&block).is_err(),
        "a block carrying a forged transfer must be rejected"
    );
    assert!(chain.add_block(block).is_err());
    assert_eq!(
        snapshot(&chain, &addrs),
        before,
        "a forged signature must not move any funds"
    );
    cleanup(dir);
}

// ---------------------------------------------------------------------------
// 3. Corruption recovery must be explicit and repeatable
// ---------------------------------------------------------------------------

/// Recovering from the same damaged store must produce the same result every
/// time. Garbage appended after the last valid record is a torn tail: the store
/// recovers to the last good block, and does so identically on every load.
#[test]
fn repeated_recovery_from_a_torn_store_is_deterministic() {
    let dir = temp_dir("torn");
    let miner = Wallet::generate();

    // Build a small v2 store.
    let expected_tip = {
        let mut chain =
            Chain::load_on_network_with_format(&dir, Network::Testnet, StorageFormat::V2).unwrap();
        for _ in 0..3 {
            let block = mine_next(&chain, &miner, vec![]);
            chain.add_block(block).unwrap();
        }
        chain.tip().hash.clone()
    };

    // Append garbage after the last valid record (a torn / interrupted write).
    let blocks_dat = dir.join("blocks.dat");
    assert!(blocks_dat.exists(), "v2 store must exist");
    {
        use std::io::Write;
        let mut f = std::fs::OpenOptions::new()
            .append(true)
            .open(&blocks_dat)
            .unwrap();
        f.write_all(&[0xde, 0xad, 0xbe, 0xef, 0x00, 0x01, 0x02])
            .unwrap();
        f.sync_all().unwrap();
    }

    // Load repeatedly: every attempt must agree, and must not lose the valid
    // prior blocks.
    let mut results = Vec::new();
    for _ in 0..3 {
        let loaded =
            Chain::load_on_network_with_format(&dir, Network::Testnet, StorageFormat::V2).unwrap();
        results.push((loaded.tip().hash.clone(), loaded.tip().height));
    }

    assert!(
        results.windows(2).all(|w| w[0] == w[1]),
        "repeated recovery must be deterministic, got {results:?}"
    );
    assert_eq!(
        results[0].0, expected_tip,
        "recovery must preserve the valid records before the torn tail"
    );
    cleanup(dir);
}

/// A chain file that is outright corrupt must fail *explicitly* — never load a
/// partially-decoded or silently-empty chain.
#[test]
fn corrupt_chain_file_fails_explicitly_and_repeatably() {
    let dir = temp_dir("corrupt");
    let miner = Wallet::generate();
    {
        let mut chain = Chain::load_on_network(&dir, Network::Testnet).unwrap();
        let block = mine_next(&chain, &miner, vec![]);
        chain.add_block(block).unwrap();
    }

    // Overwrite the v1 chain file with garbage.
    let chain_file = dir.join("chain.json");
    assert!(chain_file.exists());
    std::fs::write(&chain_file, b"{ this is not valid json at all ][").unwrap();

    // Every attempt must fail the same way — no panic, no silent empty chain.
    for attempt in 0..3 {
        let result = Chain::load_on_network(&dir, Network::Testnet);
        assert!(
            result.is_err(),
            "attempt {attempt}: a corrupt chain file must fail explicitly, not load silently"
        );
    }
    cleanup(dir);
}

// ---------------------------------------------------------------------------
// 4. Wallet robustness
// ---------------------------------------------------------------------------

/// Malformed wallet files must be rejected without panicking, and must never
/// echo secret material in the error.
#[test]
fn malformed_wallet_files_are_rejected_without_panic_or_leak() {
    let dir = temp_dir("wallet");
    let cases: Vec<(&str, &[u8])> = vec![
        ("empty", b""),
        ("not_json", b"definitely not json"),
        ("empty_object", b"{}"),
        ("null", b"null"),
        ("array", b"[]"),
        ("wrong_types", br#"{"private_key":123,"public_key":true}"#),
        ("truncated", br#"{"private_key":"aabb"#),
        (
            "bad_hex",
            br#"{"private_key":"zzzz","public_key_hex":"zzzz"}"#,
        ),
        (
            "short_key",
            br#"{"private_key":"00","public_key_hex":"00"}"#,
        ),
        (
            "unknown_fields",
            br#"{"unknown":"x","another":{"nested":[1,2,3]}}"#,
        ),
    ];

    for (name, bytes) in cases {
        let path = dir.join(format!("wallet_{name}.json"));
        std::fs::write(&path, bytes).unwrap();

        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            Wallet::load_from_file(&path)
        }));
        let result = outcome.unwrap_or_else(|_| panic!("loading wallet `{name}` panicked"));
        assert!(
            result.is_err(),
            "malformed wallet `{name}` must be rejected"
        );

        // The error must not echo the file contents back (no secret leakage).
        let message = format!("{:?}", result.err().unwrap());
        assert!(
            !message.contains("aabb"),
            "wallet error for `{name}` must not echo key material: {message}"
        );
    }
    cleanup(dir);
}

/// A wallet's debug/display representation must never contain the private key.
#[test]
fn wallet_never_exposes_private_key_in_output() {
    let w = Wallet::generate();
    let secret = w.private_key_hex();
    assert!(!secret.is_empty());

    for rendering in [
        format!("{w:?}"),
        w.address(),
        w.public_key_hex(),
        w.pk_b64(),
    ] {
        assert!(
            !rendering.contains(&secret),
            "a wallet rendering leaked the private key"
        );
    }
}
