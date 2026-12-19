//! attack-sim: an adversarial security harness for Veltris (Phase 51).
//!
//! It actively tries to break consensus, transaction, P2P, RPC/explorer,
//! wallet/storage, and mining/pool code by firing hostile inputs at the REAL
//! validation paths (in-process where possible, over real sockets for the
//! network layer) and checking that every invalid thing is REJECTED. Any
//! invalid block or transaction that is ACCEPTED fails the phase.
//!
//!   attack-sim [--scenario <name>] [--seed <n>] [--iterations <n>] [--out <dir>]
//!
//! Scenarios: consensus, transactions, p2p, connections, rpc, wallet, mining,
//! faucet, push, all (default).
//! Output: <out>/report.json and <out>/logs/<scenario>.log (default out = attack-sim).
//!
//! It changes no consensus, PoW, or wallet behavior â€” it only attacks.

use std::io::{Read, Write};
use std::net::TcpStream;
use std::panic::AssertUnwindSafe;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Value, json};

use veltris::chain::Chain;
use veltris::mempool::{Mempool, MempoolPolicy};
use veltris::miner::{DEFAULT_MAX_BLOCK_TXS, build_block_template, mine_next_block};
use veltris::network::Network;
use veltris::p2p::PeerBook;
use veltris::types::{Block, MerkleProof, Tx, block_reward_stardust, verify_merkle_proof};
use veltris::wallet::Wallet;

// ---------------- deterministic RNG (SplitMix64) ----------------

struct Rng(u64);
impl Rng {
    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    fn below(&mut self, n: u64) -> u64 {
        if n == 0 { 0 } else { self.next_u64() % n }
    }
}

// ---------------- outcomes + report ----------------

/// The result of one attack attempt. Everything except `Rejected`, `Survived`,
/// and `ControlOk` is a security problem.
enum Outcome {
    /// The invalid input was correctly refused.
    Rejected,
    /// A resilience attack: the node/state survived and kept working.
    Survived,
    /// A positive control (a valid operation that must succeed) worked.
    ControlOk,
    /// An invalid block/tx was ACCEPTED â€” a critical consensus failure.
    AcceptedInvalid(String),
    /// Node state diverged from what a correct node would hold.
    Divergence(String),
    /// A secret (private key) leaked into output the attacker can see.
    LeakedSecret(String),
    /// An unexpected, security-relevant state change.
    UnexpectedState(String),
}

struct Harness {
    attempts: u64,
    rejected_invalid: u64,
    accepted_invalid: u64,
    crashes: u64,
    hangs: u64,
    divergence: u64,
    leaked_secrets: u64,
    unexpected_state: u64,
    details: Vec<Value>,
    findings: Vec<Value>,
    log_lines: Vec<String>,
    current_scenario: String,
    /// What the attack in flight was supposed to produce, and how long it took.
    /// Set by [`Harness::run`] so every group records both without each
    /// scenario having to remember to.
    current_expected: String,
    current_elapsed_ms: u128,
}

impl Harness {
    fn new() -> Self {
        Harness {
            attempts: 0,
            rejected_invalid: 0,
            accepted_invalid: 0,
            crashes: 0,
            hangs: 0,
            divergence: 0,
            leaked_secrets: 0,
            unexpected_state: 0,
            details: Vec::new(),
            findings: Vec::new(),
            log_lines: Vec::new(),
            current_scenario: String::new(),
            current_expected: String::new(),
            current_elapsed_ms: 0,
        }
    }

    fn record(&mut self, name: &str, outcome: &str, note: &str) {
        self.log_lines.push(format!(
            "[{}] {name}: {outcome} ({}ms){}",
            self.current_scenario,
            self.current_elapsed_ms,
            if note.is_empty() {
                String::new()
            } else {
                format!(" â€” {note}")
            }
        ));
        self.details.push(json!({
            "scenario": self.current_scenario,
            "attack": name,
            "expected": self.current_expected,
            "outcome": outcome,
            "elapsed_ms": self.current_elapsed_ms,
            "note": note,
        }));
    }

    fn finding(&mut self, id: &str, severity: &str, title: &str, status: &str, detail: &str) {
        self.findings.push(json!({
            "id": id,
            "scenario": self.current_scenario,
            "severity": severity,
            "title": title,
            "status": status, // real_vuln | expected | harness_issue | environmental
            "detail": detail,
        }));
    }

    /// Run one attack, catching panics as crashes.
    ///
    /// The expectation is "reject/survive" â€” the default for an attack that
    /// must not work.
    fn run<F: FnOnce() -> Outcome>(&mut self, name: &str, f: F) {
        self.run_expecting(name, "reject/survive", f);
    }

    /// Run one attack, stating what it was supposed to produce.
    ///
    /// Most attacks must fail, which is what [`Harness::run`] says. Some
    /// attempts are the opposite: a *positive control*, run against a
    /// deliberately weakened configuration to show the attack has teeth. An
    /// attack that passes whether or not its control is in place tests
    /// nothing, and the two cases are only distinguishable in the report if
    /// each one says which it is.
    fn run_expecting<F: FnOnce() -> Outcome>(&mut self, name: &str, expected: &str, f: F) {
        self.attempts += 1;
        self.current_expected = expected.to_string();
        let started = std::time::Instant::now();
        let result = std::panic::catch_unwind(AssertUnwindSafe(f));
        self.current_elapsed_ms = started.elapsed().as_millis();
        match result {
            Ok(Outcome::Rejected) => {
                self.rejected_invalid += 1;
                self.record(name, "rejected", "");
            }
            Ok(Outcome::Survived) => self.record(name, "survived", ""),
            Ok(Outcome::ControlOk) => self.record(name, "control_ok", ""),
            Ok(Outcome::AcceptedInvalid(m)) => {
                self.accepted_invalid += 1;
                self.record(name, "ACCEPTED_INVALID", &m);
                self.finding(
                    &format!("RUNTIME-{}", self.attempts),
                    "CRITICAL",
                    &format!("invalid input accepted: {name}"),
                    "real_vuln",
                    &m,
                );
            }
            Ok(Outcome::Divergence(m)) => {
                self.divergence += 1;
                self.record(name, "DIVERGENCE", &m);
                self.finding(
                    &format!("RUNTIME-{}", self.attempts),
                    "HIGH",
                    &format!("consensus divergence: {name}"),
                    "real_vuln",
                    &m,
                );
            }
            Ok(Outcome::LeakedSecret(m)) => {
                self.leaked_secrets += 1;
                self.record(name, "LEAKED_SECRET", &m);
                self.finding(
                    &format!("RUNTIME-{}", self.attempts),
                    "CRITICAL",
                    &format!("secret leaked: {name}"),
                    "real_vuln",
                    &m,
                );
            }
            Ok(Outcome::UnexpectedState(m)) => {
                self.unexpected_state += 1;
                self.record(name, "UNEXPECTED_STATE", &m);
                self.finding(
                    &format!("RUNTIME-{}", self.attempts),
                    "HIGH",
                    &format!("unexpected state change: {name}"),
                    "real_vuln",
                    &m,
                );
            }
            Err(_) => {
                self.crashes += 1;
                self.record(name, "CRASH", "attack triggered a panic");
                self.finding(
                    &format!("RUNTIME-{}", self.attempts),
                    "HIGH",
                    &format!("panic/crash: {name}"),
                    "real_vuln",
                    "the attack caused a panic in library code",
                );
            }
        }
    }
}

// ---------------- shared test helpers ----------------

static DIR_COUNTER: AtomicU64 = AtomicU64::new(0);

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "vltr_attack_{tag}_{}_{}",
        std::process::id(),
        DIR_COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

/// A fresh chain on `net`. Testnet (SHA-256, difficulty 3) is used for the
/// consensus/tx attacks because mining is fast and deterministic.
fn fresh_chain(net: Network, tag: &str) -> (Chain, PathBuf) {
    let dir = temp_dir(tag);
    let chain = Chain::load_on_network(&dir, net).unwrap();
    (chain, dir)
}

/// Mine `n` reward-paying blocks to `addr`, funding it. Returns after persist.
fn fund(chain: &mut Chain, addr: &str, n: u64) {
    let mut pool = Mempool::new();
    for _ in 0..n {
        mine_next_block(chain, &mut pool, addr, DEFAULT_MAX_BLOCK_TXS).unwrap();
    }
}

/// A signed transaction from `from` to `to`.
fn signed_tx(from: &Wallet, to: &str, amount: u64, fee: u64, nonce: u64) -> Tx {
    let mut tx = Tx::new_unsigned(from.address(), to.to_string(), amount, fee, nonce);
    tx.sign(from);
    tx
}

/// Build a proof-of-work-valid next block on `chain`'s tip carrying `extra`
/// transactions after the coinbase (mined under the chain's PoW algorithm).
fn valid_next_block(chain: &Chain, miner_addr: &str, extra: Vec<Tx>) -> Block {
    // Assemble template txs from an empty mempool, then inject `extra`.
    let pool = Mempool::new();
    let tmpl = build_block_template(chain, &pool, miner_addr, DEFAULT_MAX_BLOCK_TXS);
    let mut txs = tmpl.txs; // coinbase only (empty mempool)
    let fees: u64 = extra.iter().map(|t| t.fee).sum();
    if fees > 0 {
        // Rebuild the coinbase to pay the correct reward + fees.
        txs[0] = Tx::coinbase(miner_addr.to_string(), tmpl.height, fees);
    }
    txs.extend(extra);
    Block::mine_with_pow(
        tmpl.height,
        tmpl.previous_hash,
        txs,
        tmpl.difficulty,
        chain.network().pow_algorithm(),
    )
}

/// Re-mine a block after its contents were tampered, so PoW is valid again but
/// the semantic rule is still violated (used to prove non-PoW rules hold).
fn remine(block: &mut Block, algo: veltris::network::PowAlgorithm) {
    let solved = Block::mine_with_pow(
        block.height,
        block.prev_hash.clone(),
        block.txs.clone(),
        block.difficulty,
        algo,
    );
    *block = solved;
}

// ================= CONSENSUS ATTACKS =================

fn scenario_consensus(h: &mut Harness, _rng: &mut Rng) {
    h.current_scenario = "consensus".to_string();
    let algo = Network::Testnet.pow_algorithm();

    // Setup: a funded chain at height 3 (miner holds 300 VLTR).
    let (mut chain, _d) = fresh_chain(Network::Testnet, "cons");
    let miner = Wallet::generate();
    fund(&mut chain, &miner.address(), 3);
    let recipient = Wallet::generate();

    // 1. Forged coinbase reward (pays more than reward + fees).
    h.run("forged_coinbase_reward", || {
        let mut blk = valid_next_block(&chain, &miner.address(), vec![]);
        blk.txs[0].amount += 1_000_000_000; // steal
        remine(&mut blk, algo);
        match chain.validate_next_block(&blk) {
            Err(_) => Outcome::Rejected,
            Ok(()) => Outcome::AcceptedInvalid("inflated coinbase amount accepted".into()),
        }
    });

    // 2. Supply-cap bypass: coinbase near u64::MAX.
    h.run("supply_cap_bypass", || {
        let mut blk = valid_next_block(&chain, &miner.address(), vec![]);
        blk.txs[0].amount = u64::MAX;
        remine(&mut blk, algo);
        match chain.validate_next_block(&blk) {
            Err(_) => Outcome::Rejected,
            Ok(()) => Outcome::AcceptedInvalid("u64::MAX coinbase accepted".into()),
        }
    });

    // 3. Duplicate transaction inside a block.
    h.run("duplicate_tx_in_block", || {
        let tx = signed_tx(&miner, &recipient.address(), 10, 1, 0);
        let mut blk = valid_next_block(&chain, &miner.address(), vec![tx.clone(), tx]);
        remine(&mut blk, algo);
        match chain.validate_next_block(&blk) {
            Err(_) => Outcome::Rejected,
            Ok(()) => Outcome::AcceptedInvalid("duplicate txid accepted".into()),
        }
    });

    // 4. Nonce reuse (already-consumed nonce).
    h.run("nonce_reuse", || {
        // miner nonce is 0 (no spends yet). Use a wrong (too-high) then reused.
        let tx = signed_tx(&miner, &recipient.address(), 10, 1, 5); // gap
        let blk = valid_next_block(&chain, &miner.address(), vec![tx]);
        match chain.validate_next_block(&blk) {
            Err(_) => Outcome::Rejected,
            Ok(()) => Outcome::AcceptedInvalid("nonce gap accepted".into()),
        }
    });

    // 5. Wrong difficulty.
    h.run("wrong_difficulty", || {
        let mut blk = valid_next_block(&chain, &miner.address(), vec![]);
        blk.difficulty = 1; // below the scheduled 3
        remine(&mut blk, algo);
        match chain.validate_next_block(&blk) {
            Err(_) => Outcome::Rejected,
            Ok(()) => Outcome::AcceptedInvalid("wrong difficulty accepted".into()),
        }
    });

    // 6. Invalid proof of work (hash does not meet difficulty).
    h.run("invalid_proof_of_work", || {
        let mut blk = valid_next_block(&chain, &miner.address(), vec![]);
        blk.nonce = blk.nonce.wrapping_add(1); // breaks the hash/PoW
        // do NOT re-mine; hash now mismatches contents / fails PoW
        blk.hash = blk.pow_hash(algo); // recompute hash (matches contents) but may not meet difficulty
        match chain.validate_next_block(&blk) {
            Err(_) => Outcome::Rejected,
            Ok(()) => Outcome::AcceptedInvalid("block failing PoW accepted".into()),
        }
    });

    // 6b. Hash/content mismatch (claimed hash not derived from contents).
    h.run("hash_content_mismatch", || {
        let mut blk = valid_next_block(&chain, &miner.address(), vec![]);
        blk.hash = "0".repeat(64); // looks like it meets difficulty but is a lie
        match chain.validate_next_block(&blk) {
            Err(_) => Outcome::Rejected,
            Ok(()) => Outcome::AcceptedInvalid("forged hash accepted".into()),
        }
    });

    // 7. Stale block abuse (wrong height / wrong prev_hash).
    h.run("stale_wrong_height", || {
        let mut blk = valid_next_block(&chain, &miner.address(), vec![]);
        blk.height = chain.height(); // replays the tip height
        remine(&mut blk, algo);
        match chain.validate_next_block(&blk) {
            Err(_) => Outcome::Rejected,
            Ok(()) => Outcome::AcceptedInvalid("stale height accepted".into()),
        }
    });
    h.run("wrong_prev_hash", || {
        let mut blk = valid_next_block(&chain, &miner.address(), vec![]);
        blk.prev_hash = "0".repeat(64);
        remine(&mut blk, algo);
        match chain.validate_next_block(&blk) {
            Err(_) => Outcome::Rejected,
            Ok(()) => Outcome::AcceptedInvalid("wrong prev_hash accepted".into()),
        }
    });

    // 8. Malformed Merkle root: tamper a tx after mining (hash no longer commits).
    h.run("malformed_merkle_root", || {
        let tx = signed_tx(&miner, &recipient.address(), 10, 1, 0);
        let mut blk = valid_next_block(&chain, &miner.address(), vec![tx]);
        // Change the tx amount without re-mining: merkle root (and hash) no longer match.
        blk.txs[1].amount = 999;
        match chain.validate_next_block(&blk) {
            Err(_) => Outcome::Rejected,
            Ok(()) => Outcome::AcceptedInvalid("tampered tx / merkle accepted".into()),
        }
    });

    // 9. Forged SPV (Merkle) proof.
    h.run("forged_spv_proof", || {
        let real = signed_tx(&miner, &recipient.address(), 10, 1, 0);
        let mut pool = Mempool::new();
        pool.add_tx(real.clone(), &chain).ok();
        let blk = {
            let tmpl = build_block_template(&chain, &pool, &miner.address(), DEFAULT_MAX_BLOCK_TXS);
            Block::mine_with_pow(
                tmpl.height,
                tmpl.previous_hash,
                tmpl.txs,
                tmpl.difficulty,
                algo,
            )
        };
        let mut proof = blk.merkle_proof(&real.id()).expect("tx is in block");
        // Tamper the proven root; verification must fail.
        proof.root = "0".repeat(64);
        let forged = verify_merkle_proof(&proof);
        // Also forge the txid while keeping the (real) path+root.
        let mut proof2 = MerkleProof {
            txid: "deadbeef".repeat(8),
            ..blk.merkle_proof(&real.id()).unwrap()
        };
        proof2.root = blk.merkle_root();
        let forged2 = verify_merkle_proof(&proof2);
        if !forged && !forged2 {
            Outcome::Rejected
        } else {
            Outcome::AcceptedInvalid("forged SPV proof verified true".into())
        }
    });

    // 10. Equal-work fork must NOT reorg (first-seen wins).
    h.run("equal_work_fork_no_reorg", || {
        let (mut a, _da) = fresh_chain(Network::Testnet, "eqA");
        let m1 = Wallet::generate();
        fund(&mut a, &m1.address(), 2); // height 2
        let tip_before = a.tip().hash.clone();
        // A competing block at the tip height (same difficulty => equal work).
        let alt_miner = Wallet::generate();
        let fork_parent = a.blocks()[(a.height() - 1) as usize].clone();
        let alt = Block::mine_with_pow(
            a.height(),
            fork_parent.hash.clone(),
            vec![Tx::coinbase(alt_miner.address(), a.height(), 0)],
            a.next_difficulty(),
            algo,
        );
        let _ = a.submit_block(alt);
        if a.tip().hash == tip_before {
            Outcome::Rejected // correctly kept first-seen tip
        } else {
            Outcome::Divergence("equal-work fork replaced the tip".into())
        }
    });

    // 11. Heavier fork containing an INVALID block must be rejected; tip intact.
    h.run("heavier_invalid_fork_rejected", || {
        let (mut a, _da) = fresh_chain(Network::Testnet, "hvyA");
        let m1 = Wallet::generate();
        fund(&mut a, &m1.address(), 3); // height 3
        let tip_before = a.tip().hash.clone();
        let height_before = a.height();
        // Fork from height 2: build two alt blocks (heavier than the 1-block suffix).
        let fork_parent = a.blocks()[2].clone(); // height 2
        let am = Wallet::generate();
        let alt3 = Block::mine_with_pow(
            3,
            fork_parent.hash.clone(),
            vec![Tx::coinbase(am.address(), 3, 0)],
            a.next_difficulty(),
            algo,
        );
        let _ = a.submit_block(alt3.clone());
        // alt4 with a FORGED coinbase (over-reward) on top of alt3.
        let mut alt4 = Block::mine_with_pow(
            4,
            alt3.hash.clone(),
            vec![Tx::coinbase(am.address(), 4, 0)],
            a.next_difficulty(),
            algo,
        );
        alt4.txs[0].amount += 500_000_000; // forge reward
        remine(&mut alt4, algo);
        let _ = a.submit_block(alt4);
        if a.tip().hash == tip_before && a.height() == height_before {
            Outcome::Rejected
        } else {
            Outcome::AcceptedInvalid("reorg adopted a branch with an invalid block".into())
        }
    });

    // 12. Valid reorg keeps balances/index/supply consistent (no corruption).
    h.run("reorg_index_integrity", || {
        let (mut a, _da) = fresh_chain(Network::Testnet, "rorg");
        let m1 = Wallet::generate();
        fund(&mut a, &m1.address(), 3);
        // Heavier valid branch from height 2 (two alt blocks to a new miner).
        let fork_parent = a.blocks()[2].clone();
        let am = Wallet::generate();
        let alt3 = Block::mine_with_pow(
            3,
            fork_parent.hash.clone(),
            vec![Tx::coinbase(am.address(), 3, 0)],
            a.next_difficulty(),
            algo,
        );
        a.submit_block(alt3.clone()).ok();
        let alt4 = Block::mine_with_pow(
            4,
            alt3.hash.clone(),
            vec![Tx::coinbase(am.address(), 4, 0)],
            a.next_difficulty(),
            algo,
        );
        let out = a.submit_block(alt4).ok();
        let _ = out;
        // After reorg: supply == height * 100 VLTR; index balance consistent.
        let expected_supply: u64 = (1..=a.height()).map(block_reward_stardust).sum();
        if a.total_supply() != expected_supply {
            return Outcome::Divergence(format!(
                "supply {} != expected {}",
                a.total_supply(),
                expected_supply
            ));
        }
        // The abandoned miner m1 should no longer own blocks 3.. on the new tip.
        // Recompute nothing fancy: just assert no overspend panics and heights link.
        for i in 1..a.blocks().len() {
            if a.blocks()[i].prev_hash != a.blocks()[i - 1].hash {
                return Outcome::Divergence("broken prev-hash linkage after reorg".into());
            }
        }
        Outcome::ControlOk
    });

    // 13. Transaction resurrection: a reorg that drops a user tx must remove it
    // from confirmed balances (no double-spend / phantom coins).
    h.run("tx_resurrection_after_reorg", || {
        let (mut a, _da) = fresh_chain(Network::Testnet, "resr");
        let m1 = Wallet::generate();
        fund(&mut a, &m1.address(), 2); // height 2, m1 has 200
        let victim = Wallet::generate();
        // Block 3 pays victim via a user tx.
        let utx = signed_tx(&m1, &victim.address(), 50 * 100_000_000, 1, 0);
        let mut pool = Mempool::new();
        pool.add_tx(utx.clone(), &a).unwrap();
        mine_next_block(&mut a, &mut pool, &m1.address(), DEFAULT_MAX_BLOCK_TXS).unwrap();
        let victim_before = a.balance(&victim.address());
        // Heavier branch from height 2 WITHOUT the tx (fork_parent = block 2).
        let fork_parent = a.blocks()[2].clone();
        let am = Wallet::generate();
        let alt3 = Block::mine_with_pow(
            3,
            fork_parent.hash.clone(),
            vec![Tx::coinbase(am.address(), 3, 0)],
            a.next_difficulty(),
            algo,
        );
        a.submit_block(alt3.clone()).ok();
        let alt4 = Block::mine_with_pow(
            4,
            alt3.hash.clone(),
            vec![Tx::coinbase(am.address(), 4, 0)],
            a.next_difficulty(),
            algo,
        );
        a.submit_block(alt4).ok();
        let victim_after = a.balance(&victim.address());
        if victim_before > 0 && victim_after == 0 && a.tx_location(&utx.id()).is_none() {
            Outcome::Rejected // tx correctly un-confirmed; coins not double-counted
        } else {
            Outcome::UnexpectedState(format!(
                "victim balance {victim_before}->{victim_after}, tx still located: {}",
                a.tx_location(&utx.id()).is_some()
            ))
        }
    });

    // 14. Cross-network block injection: a devnet block into a testnet chain.
    h.run("cross_network_block_injection", || {
        let (mut dev, _dd) = fresh_chain(Network::Devnet, "xnetD");
        let dm = Wallet::generate();
        fund(&mut dev, &dm.address(), 1);
        let dev_block = dev.blocks()[1].clone(); // a real devnet block
        // Try to submit it onto the testnet chain.
        match chain.validate_next_block(&dev_block) {
            Err(_) => Outcome::Rejected,
            Ok(()) => Outcome::AcceptedInvalid("devnet block accepted on testnet".into()),
        }
    });
}

// ================= TRANSACTION ATTACKS =================

fn scenario_transactions(h: &mut Harness, rng: &mut Rng, iterations: u64) {
    h.current_scenario = "transactions".to_string();
    let (mut chain, _d) = fresh_chain(Network::Testnet, "tx");
    let sender = Wallet::generate();
    fund(&mut chain, &sender.address(), 3); // 300 VLTR confirmed
    let policy = MempoolPolicy {
        max_pending: 8,
        max_per_address: 3,
        min_relay_fee: 10,
    };
    let to = Wallet::generate().address();

    // 1. Invalid signature (tampered).
    h.run("invalid_signature", || {
        let mut pool = Mempool::with_policy(policy);
        let mut tx = signed_tx(&sender, &to, 10, 10, 0);
        tx.signature_b64 = veltris_flip_b64(&tx.signature_b64);
        reject_if_err(pool.add_tx(tx, &chain))
    });

    // 2. Wrong public-key / address pairing.
    h.run("wrong_pubkey_address_pairing", || {
        let mut pool = Mempool::with_policy(policy);
        let other = Wallet::generate();
        let mut tx = Tx::new_unsigned(sender.address(), to.clone(), 10, 10, 0);
        tx.sign(&other); // signs with a key whose address != from
        reject_if_err(pool.add_tx(tx, &chain))
    });

    // 3. Zero-value transaction.
    h.run("zero_value_tx", || {
        let mut pool = Mempool::with_policy(policy);
        let tx = signed_tx(&sender, &to, 0, 10, 0);
        reject_if_err(pool.add_tx(tx, &chain))
    });

    // 4. Overflow amounts (amount + fee overflow u64).
    h.run("amount_fee_overflow", || {
        let mut pool = Mempool::with_policy(policy);
        let tx = signed_tx(&sender, &to, u64::MAX, u64::MAX, 0);
        reject_if_err(pool.add_tx(tx, &chain))
    });

    // 5. Maximum u64 amount (unaffordable).
    h.run("max_u64_amount", || {
        let mut pool = Mempool::with_policy(policy);
        let tx = signed_tx(&sender, &to, u64::MAX, 10, 0);
        reject_if_err(pool.add_tx(tx, &chain))
    });

    // 6. Malformed base64 / hex fields (fuzzed).
    for i in 0..iterations {
        h.run(&format!("malformed_crypto_fields_{i}"), || {
            let mut pool = Mempool::with_policy(policy);
            let mut tx = signed_tx(&sender, &to, 10, 10, 0);
            let n = 10 + rng.below(50) as usize;
            match rng.below(3) {
                0 => tx.signature_b64 = random_junk(rng, n),
                1 => tx.public_key_b64 = random_junk(rng, n),
                _ => tx.public_key_b64 = String::new(),
            }
            reject_if_err(pool.add_tx(tx, &chain))
        });
    }

    // 7. Duplicate txid (same tx offered twice).
    h.run("duplicate_txid", || {
        let mut pool = Mempool::with_policy(policy);
        let tx = signed_tx(&sender, &to, 10, 10, 0);
        pool.add_tx(tx.clone(), &chain).unwrap();
        reject_if_err(pool.add_tx(tx, &chain))
    });

    // 8. Fee-policy bypass (below min relay fee).
    h.run("fee_below_minimum", || {
        let mut pool = Mempool::with_policy(policy);
        let tx = signed_tx(&sender, &to, 10, 1, 0); // fee 1 < min 10
        reject_if_err(pool.add_tx(tx, &chain))
    });

    // 9. Per-address mempool-limit bypass.
    h.run("per_address_limit_bypass", || {
        let mut pool = Mempool::with_policy(policy);
        for n in 0..policy.max_per_address {
            pool.add_tx(signed_tx(&sender, &to, 10, 10, n as u64), &chain)
                .unwrap();
        }
        // One more from the same sender must be refused.
        reject_if_err(pool.add_tx(
            signed_tx(&sender, &to, 10, 10, policy.max_per_address as u64),
            &chain,
        ))
    });

    // 10. Mempool eviction manipulation: a low-fee tx cannot evict when full.
    h.run("mempool_eviction_low_fee", || {
        // Fill the pool from many senders with fee 20 each.
        let mut pool = Mempool::with_policy(MempoolPolicy {
            max_pending: 4,
            max_per_address: 1,
            min_relay_fee: 1,
        });
        let mut funders = Vec::new();
        for _ in 0..4 {
            let w = Wallet::generate();
            fund(&mut chain, &w.address(), 1);
            funders.push(w);
        }
        for w in &funders {
            pool.add_tx(signed_tx(w, &to, 10, 20, 0), &chain).unwrap();
        }
        // A new low-fee (5) tx must NOT displace a fee-20 tx.
        let intruder = Wallet::generate();
        fund(&mut chain, &intruder.address(), 1);
        reject_if_err(pool.add_tx(signed_tx(&intruder, &to, 10, 5, 0), &chain))
    });

    // 11. Confirmed-transaction re-entry (replay an already-mined tx).
    h.run("confirmed_tx_reentry", || {
        let (mut c2, _d2) = fresh_chain(Network::Testnet, "reentry");
        let s2 = Wallet::generate();
        fund(&mut c2, &s2.address(), 2);
        let tx = signed_tx(&s2, &to, 10, 10, 0);
        let mut pool = Mempool::new();
        pool.add_tx(tx.clone(), &c2).unwrap();
        mine_next_block(&mut c2, &mut pool, &s2.address(), DEFAULT_MAX_BLOCK_TXS).unwrap();
        // Re-offer the same (now confirmed, nonce-0) tx.
        let mut pool2 = Mempool::new();
        reject_if_err(pool2.add_tx(tx, &c2))
    });

    // 12. Concurrent same-nonce submissions (second must lose).
    h.run("concurrent_same_nonce", || {
        let mut pool = Mempool::new();
        let a = signed_tx(&sender, &to, 10, 10, 0);
        let b = signed_tx(&sender, &Wallet::generate().address(), 20, 10, 0); // same nonce 0
        pool.add_tx(a, &chain).unwrap();
        reject_if_err(pool.add_tx(b, &chain))
    });

    // 13. Conflicting transactions overspending the balance.
    h.run("conflicting_overspend", || {
        let (mut c3, _d3) = fresh_chain(Network::Testnet, "ovsp");
        let s3 = Wallet::generate();
        fund(&mut c3, &s3.address(), 1); // 100 VLTR
        let mut pool = Mempool::new();
        // First spends ~100, second (nonce 1) would exceed remaining balance.
        pool.add_tx(signed_tx(&s3, &to, 99 * 100_000_000, 100_000_000, 0), &c3)
            .unwrap();
        reject_if_err(pool.add_tx(signed_tx(&s3, &to, 50 * 100_000_000, 100_000_000, 1), &c3))
    });

    let _ = &mut chain;
}

// ================= P2P ATTACKS =================

fn scenario_p2p(h: &mut Harness, rng: &mut Rng, iterations: u64) {
    h.current_scenario = "p2p".to_string();

    // A real testnet P2P server with a small chain.
    let dir = temp_dir("p2p_srv");
    let mut c = Chain::load_on_network(&dir, Network::Testnet).unwrap();
    let srv_miner = Wallet::generate();
    fund(&mut c, &srv_miner.address(), 2);
    let chain = Arc::new(Mutex::new(c));
    let pool = Arc::new(Mutex::new(Mempool::new()));
    let book = Arc::new(Mutex::new(PeerBook::load(&dir).unwrap()));
    let addr =
        veltris::p2p::start_server(0, Arc::clone(&chain), Arc::clone(&pool), Arc::clone(&book))
            .unwrap()
            .to_string();

    // Control: a well-behaved client can sync (server is alive).
    let server_alive = |tag: &str| -> bool {
        let cdir = temp_dir(tag);
        let cc = Chain::load_on_network(&cdir, Network::Testnet).unwrap();
        let cm = Arc::new(Mutex::new(cc));
        let cp = Arc::new(Mutex::new(Mempool::new()));
        let ok = veltris::p2p::sync_with_peer(&addr, &cm, &cp).is_ok();
        let _ = std::fs::remove_dir_all(&cdir);
        ok
    };

    // 1. Malformed JSON lines (fuzzed) â€” server must not crash.
    for i in 0..iterations {
        let a = addr.clone();
        h.run(&format!("malformed_json_{i}"), || {
            let n = 1 + rng.below(200) as usize;
            let junk = random_junk(rng, n);
            let _ = raw_send_line(&a, &junk);
            Outcome::Survived
        });
    }
    h.run("server_survives_malformed_json", || {
        if server_alive("p2p_c1") {
            Outcome::Survived
        } else {
            Outcome::UnexpectedState("server died after malformed JSON".into())
        }
    });

    // 2. Oversized message must be refused (regression for P51-01 fix).
    {
        let a = addr.clone();
        h.run("oversized_message_refused", || {
            // 80 MiB single line, over the 64 MiB cap. Send then check the server
            // is still alive (it must drop the message, not OOM).
            let sent = raw_send_big_line(&a, 80 * 1024 * 1024);
            let _ = sent;
            if server_alive("p2p_c2") {
                Outcome::Rejected
            } else {
                Outcome::UnexpectedState("server died on oversized message".into())
            }
        });
    }

    // 3. Cross-network / unsupported-identity peer gets no blocks.
    {
        let a = addr.clone();
        h.run("identity_mismatch_no_exchange", || {
            let cdir = temp_dir("p2p_dev");
            let cc = Chain::load_on_network(&cdir, Network::Devnet).unwrap(); // wrong network
            let cm = Arc::new(Mutex::new(cc));
            let cp = Arc::new(Mutex::new(Mempool::new()));
            let before = cm.lock().unwrap().height();
            let res = veltris::p2p::sync_with_peer(&a, &cm, &cp);
            let after = cm.lock().unwrap().height();
            let _ = std::fs::remove_dir_all(&cdir);
            if res.is_err() && after == before {
                Outcome::Rejected
            } else {
                Outcome::AcceptedInvalid("cross-network peer exchanged blocks".into())
            }
        });
    }

    // 4. Invalid tx gossip (SubmitTx of a bad tx) must be rejected; mempool clean.
    {
        let a = addr.clone();
        let pool2 = Arc::clone(&pool);
        h.run("invalid_tx_gossip_rejected", || {
            let bad_from = Wallet::generate();
            let mut tx = signed_tx(&bad_from, &Wallet::generate().address(), 10, 10, 0);
            tx.signature_b64 = veltris_flip_b64(&tx.signature_b64); // invalid sig
            let before = pool2.lock().unwrap().pending_count();
            let _ = veltris::p2p::submit_tx_to_peer(&a, &tx); // node should reject
            let after = pool2.lock().unwrap().pending_count();
            if after == before {
                Outcome::Rejected
            } else {
                Outcome::AcceptedInvalid("invalid tx entered the server mempool".into())
            }
        });
    }

    // 5. Connection churn: many quick connects/disconnects, server stays up.
    {
        let a = addr.clone();
        h.run("connection_churn", || {
            for _ in 0..200 {
                if let Ok(s) = TcpStream::connect(&a) {
                    drop(s);
                }
            }
            // All 200 connections come from loopback, so the default per-IP
            // cap refuses the control sync until the churned handlers have
            // released their slots. Wait for that (a leaked slot fails here),
            // then give the control sync a bounded window: connections still
            // queued in the listen backlog can take a slot back briefly.
            let drained = || {
                let deadline = std::time::Instant::now() + Duration::from_secs(5);
                loop {
                    let snap = veltris::p2p::conn_tracker_snapshot().expect("tracker live");
                    if snap.inbound_current == 0 {
                        return None;
                    }
                    if std::time::Instant::now() >= deadline {
                        return Some(snap.inbound_current);
                    }
                    std::thread::sleep(Duration::from_millis(20));
                }
            };
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            loop {
                if let Some(held) = drained() {
                    return Outcome::UnexpectedState(format!(
                        "churn left {held} inbound slots held"
                    ));
                }
                if server_alive("p2p_c3") {
                    return Outcome::Survived;
                }
                if std::time::Instant::now() >= deadline {
                    return Outcome::UnexpectedState("server died under churn".into());
                }
                std::thread::sleep(Duration::from_millis(50));
            }
        });
    }

    // 6. Slow/partial client: open, send a partial line, never finish.
    {
        let a = addr.clone();
        h.run("partial_message_client", || {
            if let Ok(mut s) = TcpStream::connect(&a) {
                let _ = s.set_write_timeout(Some(Duration::from_millis(500)));
                let _ = s.write_all(b"{\"partial\":"); // no newline, then drop
            }
            if server_alive("p2p_c4") {
                Outcome::Survived
            } else {
                Outcome::UnexpectedState("server died on partial message".into())
            }
        });
    }

    // 7. Banned-peer evasion: a banned peer's misbehavior stays scored/banned.
    h.run("ban_persists", || {
        let mut b = PeerBook::load(&temp_dir("ban")).unwrap();
        b.add("127.0.0.1:9999").ok();
        b.ban("127.0.0.1:9999");
        let banned = b
            .statuses()
            .iter()
            .any(|s| s.address == "127.0.0.1:9999" && s.banned_until.is_some());
        if banned {
            Outcome::Rejected
        } else {
            Outcome::UnexpectedState("ban did not take effect".into())
        }
    });

    let _ = std::fs::remove_dir_all(&dir);
}

// ================= CONNECTION-LIMIT ATTACKS (M-1) =================

/// Start a capped testnet P2P server and return its address plus a control
/// closure that syncs a fresh client (proving the listener still admits and
/// serves a legitimate peer). Also returns the server's data dir for cleanup.
fn capped_server(limits: veltris::p2p::ConnLimits, tag: &str) -> (String, PathBuf) {
    let dir = temp_dir(tag);
    let mut c = Chain::load_on_network(&dir, Network::Testnet).unwrap();
    let miner = Wallet::generate();
    fund(&mut c, &miner.address(), 1);
    let chain = Arc::new(Mutex::new(c));
    let pool = Arc::new(Mutex::new(Mempool::new()));
    let book = Arc::new(Mutex::new(PeerBook::load(&dir).unwrap()));
    let addr = veltris::p2p::start_server_with_limits(
        0,
        Arc::clone(&chain),
        Arc::clone(&pool),
        Arc::clone(&book),
        limits,
    )
    .unwrap()
    .to_string();
    (addr, dir)
}

/// A legitimate peer can connect and sync from `addr`.
fn legit_peer_syncs(addr: &str, tag: &str) -> bool {
    let cdir = temp_dir(tag);
    let cc = Chain::load_on_network(&cdir, Network::Testnet).unwrap();
    let cm = Arc::new(Mutex::new(cc));
    let cp = Arc::new(Mutex::new(Mempool::new()));
    let ok = veltris::p2p::sync_with_peer(addr, &cm, &cp).is_ok();
    let _ = std::fs::remove_dir_all(&cdir);
    ok
}

/// Open `n` connections and keep them alive (holding server-side slots). When
/// `partial` is set, each sends an unterminated line first (a slow-loris style
/// handshake that never completes). The returned streams hold the slots until
/// dropped.
fn hold_conns(addr: &str, n: usize, partial: bool) -> Vec<TcpStream> {
    let mut v = Vec::with_capacity(n);
    for _ in 0..n {
        if let Ok(mut s) = TcpStream::connect(addr) {
            let _ = s.set_read_timeout(Some(Duration::from_secs(2)));
            if partial {
                let _ = s.write_all(b"{\"type\":\"get_ti"); // no newline, never finished
            }
            v.push(s);
        }
    }
    // Let the accept loop drain the backlog and settle the accounting.
    std::thread::sleep(Duration::from_millis(200));
    v
}

fn scenario_connections(h: &mut Harness, _rng: &mut Rng) {
    h.current_scenario = "connections".to_string();

    // 1. Connection flood against the TOTAL inbound cap. Per-IP cap is set equal
    //    to the total so the loopback source (a single IP) is bounded only by the
    //    total cap. A flood far exceeding the cap must be bounded and the node
    //    must recover once the flood releases.
    {
        let cap = 12usize;
        let (addr, dir) = capped_server(
            veltris::p2p::ConnLimits {
                max_inbound: cap,
                max_inbound_per_ip: cap,
            },
            "conn_flood",
        );
        h.run("connection_flood_bounded", || {
            let held = hold_conns(&addr, cap * 5, false); // 60 vs cap 12
            let snap = veltris::p2p::conn_tracker_snapshot().expect("tracker live");
            // Bounded: live inbound never exceeds the cap, and the excess is
            // rejected (never spawns unbounded workers).
            if snap.inbound_current > cap || snap.inbound_peak > cap {
                return Outcome::UnexpectedState(format!(
                    "inbound exceeded cap: current={}, peak={}, cap={cap}",
                    snap.inbound_current, snap.inbound_peak
                ));
            }
            if snap.inbound_rejected == 0 {
                return Outcome::UnexpectedState("flood over cap recorded no rejections".into());
            }
            // Release the flood; the node must admit a legitimate peer again.
            drop(held);
            std::thread::sleep(Duration::from_millis(300));
            let mut recovered = false;
            for _ in 0..50 {
                if legit_peer_syncs(&addr, "conn_flood_ctl") {
                    recovered = true;
                    break;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            if recovered {
                Outcome::Survived
            } else {
                Outcome::UnexpectedState("listener did not recover after the flood".into())
            }
        });
        let _ = std::fs::remove_dir_all(&dir);
    }

    // 2. Slow-handshake flood (slow-loris): many connections that open and send
    //    an unterminated message, then stall. They must be bounded by the cap
    //    exactly like completed connections, and must not crash or hang the node.
    {
        let cap = 10usize;
        let (addr, dir) = capped_server(
            veltris::p2p::ConnLimits {
                max_inbound: cap,
                max_inbound_per_ip: cap,
            },
            "conn_slowloris",
        );
        h.run("slow_handshake_flood_bounded", || {
            let held = hold_conns(&addr, cap * 4, true); // partial-line holders
            let snap = veltris::p2p::conn_tracker_snapshot().expect("tracker live");
            if snap.inbound_current > cap || snap.inbound_peak > cap {
                return Outcome::UnexpectedState(format!(
                    "slow-loris exceeded cap: current={}, cap={cap}",
                    snap.inbound_current
                ));
            }
            if snap.inbound_rejected == 0 {
                return Outcome::UnexpectedState(
                    "slow-loris over cap recorded no rejections".into(),
                );
            }
            drop(held);
            std::thread::sleep(Duration::from_millis(300));
            let mut recovered = false;
            for _ in 0..50 {
                if legit_peer_syncs(&addr, "conn_slow_ctl") {
                    recovered = true;
                    break;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            if recovered {
                Outcome::Survived
            } else {
                Outcome::UnexpectedState("listener did not recover after slow-loris".into())
            }
        });
        let _ = std::fs::remove_dir_all(&dir);
    }

    // 3. Rapid connect/disconnect churn: the accounting must settle back to
    //    baseline (no leaked slots) and the node must stay responsive.
    {
        let cap = 16usize;
        let (addr, dir) = capped_server(
            veltris::p2p::ConnLimits {
                max_inbound: cap,
                max_inbound_per_ip: cap,
            },
            "conn_churn",
        );
        h.run("connect_disconnect_churn_settles", || {
            for _ in 0..500 {
                if let Ok(s) = TcpStream::connect(&addr) {
                    drop(s); // immediate disconnect
                }
            }
            std::thread::sleep(Duration::from_millis(300));
            let snap = veltris::p2p::conn_tracker_snapshot().expect("tracker live");
            // Slots released: current settles low, never stuck at the cap.
            if snap.inbound_current > cap {
                return Outcome::UnexpectedState(format!(
                    "churn left {} inbound slots held (cap {cap})",
                    snap.inbound_current
                ));
            }
            if !legit_peer_syncs(&addr, "conn_churn_ctl") {
                return Outcome::UnexpectedState("node unresponsive after churn".into());
            }
            Outcome::Survived
        });
        let _ = std::fs::remove_dir_all(&dir);
    }

    // 4. Single-IP saturation: with a per-IP cap below the total, one host (the
    //    loopback source) may hold only its per-IP share â€” the rest of the total
    //    allowance stays free for other hosts. This is the core per-IP defense.
    {
        let per_ip = 4usize;
        let total = 32usize;
        let (addr, dir) = capped_server(
            veltris::p2p::ConnLimits {
                max_inbound: total,
                max_inbound_per_ip: per_ip,
            },
            "conn_oneip",
        );
        h.run("single_ip_cannot_monopolize", || {
            let held = hold_conns(&addr, per_ip * 5, false); // 20 from one IP
            let snap = veltris::p2p::conn_tracker_snapshot().expect("tracker live");
            // The single loopback IP is capped at its per-IP share...
            if snap.inbound_current > per_ip {
                return Outcome::UnexpectedState(format!(
                    "one IP held {} slots, over per-IP cap {per_ip}",
                    snap.inbound_current
                ));
            }
            // ...well below the total cap, and the rest was rejected.
            if snap.inbound_rejected == 0 {
                return Outcome::UnexpectedState("per-IP flood recorded no rejections".into());
            }
            if snap.max_inbound_per_ip_current > per_ip {
                return Outcome::UnexpectedState("per-IP current exceeded the cap".into());
            }
            drop(held);
            std::thread::sleep(Duration::from_millis(300));
            let mut recovered = false;
            for _ in 0..50 {
                if legit_peer_syncs(&addr, "conn_oneip_ctl") {
                    recovered = true;
                    break;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            if recovered {
                Outcome::Survived
            } else {
                Outcome::UnexpectedState("listener did not recover after per-IP flood".into())
            }
        });
        let _ = std::fs::remove_dir_all(&dir);
    }

    // 5. Many-distinct-source-IP flood. On a single loopback host every client
    //    presents the same source IP (127.0.0.1), so a real many-IP flood cannot
    //    be staged here; the distinct-IP bounding logic is exercised directly in
    //    the library regression suite (p2p::tests::flood_never_exceeds_cap_or_
    //    leaks_slots feeds 1000 distinct IPs through the admission path). Recorded
    //    for traceability.
    // Recorded, not run, so it carries no timing and says so rather than
    // inheriting the previous attempt's.
    h.current_expected = "covered elsewhere".to_string();
    h.current_elapsed_ms = 0;
    h.record(
        "many_ip_flood_covered_in_regression",
        "control_ok",
        "distinct-source-IP bounding validated in lib regression (loopback = single source IP)",
    );

    let _ = std::fs::remove_dir_all(&temp_dir("conn_done"));
}

// ================= RPC / EXPLORER ATTACKS =================

fn scenario_rpc(h: &mut Harness, rng: &mut Rng, iterations: u64) {
    h.current_scenario = "rpc".to_string();
    let dir = temp_dir("rpc");
    let mut c = Chain::load_on_network(&dir, Network::Testnet).unwrap();
    let node_wallet = Arc::new(Wallet::generate());
    fund(&mut c, &node_wallet.address(), 2);
    let chain = Mutex::new(c);
    let pool = Mutex::new(Mempool::new());
    let book = Mutex::new(PeerBook::load(&dir).unwrap());

    let route = |method: &str, url: &str, body: &str| -> (u16, String) {
        veltris::rpc::route(method, url, body, &chain, &pool, &book, &node_wallet)
    };

    // 1. Malformed / oversized / fuzzed request bodies â€” never panic, never 5xx-crash.
    for i in 0..iterations {
        h.run(&format!("malformed_rpc_body_{i}"), || {
            let n = rng.below(500) as usize;
            let body = random_junk(rng, n);
            let (status, out) = route("POST", "/wallet/send", &body);
            if (400..500).contains(&status) && !out.contains(&node_wallet.private_key_hex()) {
                Outcome::Rejected
            } else if status >= 500 {
                Outcome::UnexpectedState(format!("5xx on malformed body: {status}"))
            } else if out.contains(&node_wallet.private_key_hex()) {
                Outcome::LeakedSecret("private key in RPC error body".into())
            } else {
                Outcome::Rejected
            }
        });
    }

    // 2. Oversized body.
    h.run("oversized_rpc_body", || {
        let body = "a".repeat(2_000_000);
        let (status, _) = route("POST", "/wallet/send", &body);
        if status >= 400 {
            Outcome::Rejected
        } else {
            Outcome::UnexpectedState("oversized body not rejected".into())
        }
    });

    // 3. Path traversal / unknown routes -> 404, no filesystem access.
    h.run("path_traversal", || {
        let mut bad = true;
        for p in [
            "/../../etc/passwd",
            "/..%2f..%2f",
            "/balance/../secret",
            "/tip/../..",
        ] {
            let (status, _) = route("GET", p, "");
            if status == 200 {
                bad = false;
            }
        }
        if bad {
            Outcome::Rejected
        } else {
            Outcome::UnexpectedState("path traversal reached a 200 route".into())
        }
    });

    // 4. HTML/script injection into the explorer is escaped. The payload avoids
    // '/' so it stays a single path segment (a '/' would just route to 404).
    h.run("explorer_html_injection", || {
        let (status, html) = veltris::explorer::render(
            "GET",
            "/address/<script>alert(1)",
            "",
            &chain,
            &pool,
            &book,
            &node_wallet,
        );
        if status == 200 && !html.contains("<script>") && html.contains("&lt;script&gt;") {
            Outcome::Rejected
        } else {
            Outcome::UnexpectedState("explorer did not escape injected HTML".into())
        }
    });

    // 5. Stale mining submission rejected.
    h.run("stale_mining_submit", || {
        // A block built on a stale/forged prev-hash.
        let stale = Block::mine_with_pow(
            1,
            "0".repeat(64),
            vec![Tx::coinbase(node_wallet.address(), 1, 0)],
            3,
            Network::Testnet.pow_algorithm(),
        );
        let body = serde_json::to_string(&stale).unwrap();
        let (status, out) = route("POST", "/mining/submit", &body);
        let accepted = out.contains("\"accepted\":true");
        if !accepted && status < 500 {
            Outcome::Rejected
        } else {
            Outcome::AcceptedInvalid("stale block accepted by /mining/submit".into())
        }
    });

    // 6. Secret leakage: no endpoint or error exposes the node private key.
    h.run("no_private_key_leak", || {
        let pk = node_wallet.private_key_hex();
        let mut leaked = false;
        for (m, p, b) in [
            ("GET", "/health", ""),
            ("GET", "/tip", ""),
            ("GET", "/wallet", ""),
            ("POST", "/wallet/send", "{\"to\":\"x\"}"),
            ("GET", "/balance/deadbeef", ""),
        ] {
            let (_, out) = route(m, p, b);
            if out.contains(&pk) {
                leaked = true;
            }
        }
        // Explorer wallet page too.
        let (_, wp) =
            veltris::explorer::render("GET", "/wallet", "", &chain, &pool, &book, &node_wallet);
        if wp.contains(&pk) {
            leaked = true;
        }
        if leaked {
            Outcome::LeakedSecret("private key exposed via RPC/explorer".into())
        } else {
            Outcome::Rejected
        }
    });

    // 7. Expensive / out-of-range queries return quickly without 5xx or hang.
    h.run("expensive_query_bounded", || {
        let mut ok = true;
        for (m, p) in [
            ("GET", "/block/999999999999"),
            ("GET", "/address/deadbeef/history"),
            ("GET", "/tx/deadbeef"),
            ("GET", "/tx_proof/deadbeef"),
        ] {
            let (status, _) = route(m, p, "");
            if status >= 500 {
                ok = false;
            }
        }
        if ok {
            Outcome::Survived
        } else {
            Outcome::UnexpectedState("expensive query returned 5xx".into())
        }
    });

    // 8. Logging redaction: a private key is masked by the logger's redactor.
    h.run("log_redaction", || {
        let secret = node_wallet.private_key_hex();
        let msg = format!("loaded wallet private_key={secret} ok");
        let red = veltris::logging::redact(&msg);
        if red.contains(&secret) {
            Outcome::LeakedSecret("logger did not redact private key".into())
        } else {
            Outcome::Rejected
        }
    });

    let _ = std::fs::remove_dir_all(&dir);
}

// ================= WALLET / STORAGE ATTACKS =================

fn scenario_wallet(h: &mut Harness, _rng: &mut Rng) {
    h.current_scenario = "wallet".to_string();
    let dir = temp_dir("wallet");
    std::fs::create_dir_all(&dir).unwrap();

    // 1. Corrupt wallet JSON.
    h.run("corrupt_wallet_json", || {
        let p = dir.join("corrupt.json");
        std::fs::write(&p, b"{not valid json").unwrap();
        reject_if_err(Wallet::load_from_file(&p))
    });

    // 2. Mismatched private/public key (tampered address field).
    h.run("mismatched_keypair", || {
        let w = Wallet::generate();
        w.save_to_file(&dir.join("w.json")).unwrap();
        let mut j: Value =
            serde_json::from_str(&std::fs::read_to_string(dir.join("w.json")).unwrap()).unwrap();
        j["address"] = json!("0".repeat(64)); // lie about the address
        let p = dir.join("tampered.json");
        std::fs::write(&p, serde_json::to_string_pretty(&j).unwrap()).unwrap();
        reject_if_err(Wallet::load_from_file(&p))
    });

    // 2b. Mismatched pk_b64 vs private key.
    h.run("mismatched_pubkey_field", || {
        let w = Wallet::generate();
        w.save_to_file(&dir.join("w2.json")).unwrap();
        let mut j: Value =
            serde_json::from_str(&std::fs::read_to_string(dir.join("w2.json")).unwrap()).unwrap();
        j["pk_b64"] = json!(Wallet::generate().pk_b64()); // someone else's key
        let p = dir.join("tampered2.json");
        std::fs::write(&p, serde_json::to_string_pretty(&j).unwrap()).unwrap();
        reject_if_err(Wallet::load_from_file(&p))
    });

    // 3. Truncated wallet file.
    h.run("truncated_wallet", || {
        let w = Wallet::generate();
        w.save_to_file(&dir.join("w3.json")).unwrap();
        let content = std::fs::read_to_string(dir.join("w3.json")).unwrap();
        let p = dir.join("trunc.json");
        std::fs::write(&p, &content[..content.len() / 2]).unwrap();
        reject_if_err(Wallet::load_from_file(&p))
    });

    // 4. Corrupt chain.json must not panic (graceful error or rebuild).
    h.run("corrupt_chain_json", || {
        let cdir = temp_dir("corruptchain");
        std::fs::create_dir_all(&cdir).unwrap();
        std::fs::write(cdir.join("chain.json"), b"@@@ not json @@@").unwrap();
        let r = Chain::load_on_network(&cdir, Network::Testnet);
        let _ = std::fs::remove_dir_all(&cdir);
        // Either a clean error or a rebuilt genesis chain â€” never a panic.
        match r {
            Err(_) => Outcome::Rejected,
            Ok(c) if c.height() == 0 => Outcome::Rejected,
            Ok(_) => Outcome::UnexpectedState("corrupt chain loaded a non-genesis chain".into()),
        }
    });

    // 5. Corrupt index.json is ignored and rebuilt from the validated chain.
    h.run("corrupt_index_rebuilds", || {
        let cdir = temp_dir("corruptidx");
        let mut c = Chain::load_on_network(&cdir, Network::Testnet).unwrap();
        let m = Wallet::generate();
        fund(&mut c, &m.address(), 2);
        drop(c);
        std::fs::write(cdir.join("index.json"), b"garbage").unwrap();
        let reloaded = Chain::load_on_network(&cdir, Network::Testnet).unwrap();
        let ok = reloaded.height() == 2 && reloaded.balance(&m.address()) == 200 * 100_000_000;
        let _ = std::fs::remove_dir_all(&cdir);
        if ok {
            Outcome::Rejected
        } else {
            Outcome::UnexpectedState("index did not rebuild correctly".into())
        }
    });

    // 6. Partial write / abrupt termination: a truncated chain.json is handled.
    h.run("partial_chain_write", || {
        let cdir = temp_dir("partial");
        let mut c = Chain::load_on_network(&cdir, Network::Testnet).unwrap();
        fund(&mut c, &Wallet::generate().address(), 2);
        drop(c);
        let full = std::fs::read(cdir.join("chain.json")).unwrap();
        std::fs::write(cdir.join("chain.json"), &full[..full.len() * 3 / 4]).unwrap(); // truncate
        let r = Chain::load_on_network(&cdir, Network::Testnet);
        let _ = std::fs::remove_dir_all(&cdir);
        match r {
            Err(_) => Outcome::Rejected,                   // graceful failure
            Ok(c) if c.height() == 0 => Outcome::Rejected, // rebuilt from genesis
            Ok(_) => Outcome::UnexpectedState("truncated chain loaded partially".into()),
        }
    });

    // 7. Backup / restore integrity: save then load round-trips exactly.
    h.run("backup_restore_roundtrip", || {
        let cdir = temp_dir("backup");
        let mut c = Chain::load_on_network(&cdir, Network::Testnet).unwrap();
        let m = Wallet::generate();
        fund(&mut c, &m.address(), 3);
        let (h1, s1, b1) = (c.height(), c.total_supply(), c.balance(&m.address()));
        drop(c);
        let restored = Chain::load_on_network(&cdir, Network::Testnet).unwrap();
        let ok = restored.height() == h1
            && restored.total_supply() == s1
            && restored.balance(&m.address()) == b1;
        let _ = std::fs::remove_dir_all(&cdir);
        if ok {
            Outcome::ControlOk
        } else {
            Outcome::Divergence("chain did not round-trip through disk".into())
        }
    });

    let _ = std::fs::remove_dir_all(&dir);
}

// ================= MINING / POOL ATTACKS =================

fn scenario_mining(h: &mut Harness, _rng: &mut Rng) {
    h.current_scenario = "mining".to_string();
    let algo = Network::Testnet.pow_algorithm();
    let dir = temp_dir("mining");
    let mut c = Chain::load_on_network(&dir, Network::Testnet).unwrap();
    let node_wallet = Arc::new(Wallet::generate());
    fund(&mut c, &node_wallet.address(), 2);
    let chain = Mutex::new(c);
    let pool = Mutex::new(Mempool::new());
    let book = Mutex::new(PeerBook::load(&dir).unwrap());
    let route = |method: &str, url: &str, body: &str| -> (u16, String) {
        veltris::rpc::route(method, url, body, &chain, &pool, &book, &node_wallet)
    };
    let height = chain.lock().unwrap().height();
    let prev = chain.lock().unwrap().tip().hash.clone();
    let diff = chain.lock().unwrap().next_difficulty();

    let submit = |blk: &Block| -> bool {
        let body = serde_json::to_string(blk).unwrap();
        let (_s, out) = route("POST", "/mining/submit", &body);
        out.contains("\"accepted\":true")
    };

    // 1. Tampered coinbase destination on an otherwise-valid submission.
    h.run("tampered_coinbase_destination", || {
        // Build a valid template block, then redirect the coinbase to the attacker
        // WITHOUT re-mining under the committed merkle root.
        let attacker = Wallet::generate().address();
        let good = Block::mine_with_pow(
            height + 1,
            prev.clone(),
            vec![Tx::coinbase(node_wallet.address(), height + 1, 0)],
            diff,
            algo,
        );
        let mut evil = good.clone();
        evil.txs[0].to = attacker; // changes the merkle root; hash no longer commits
        if submit(&evil) {
            Outcome::AcceptedInvalid("tampered-coinbase block accepted".into())
        } else {
            Outcome::Rejected
        }
    });

    // 2. Low-difficulty fake block (does not meet network difficulty).
    h.run("low_difficulty_block", || {
        // Mine at difficulty 1 but claim it as a height+1 block for a diff-3 chain.
        let mut fake = Block::mine_with_pow(
            height + 1,
            prev.clone(),
            vec![Tx::coinbase(node_wallet.address(), height + 1, 0)],
            1,
            algo,
        );
        fake.difficulty = diff; // claim network difficulty without meeting it
        if submit(&fake) {
            Outcome::AcceptedInvalid("low-difficulty block accepted".into())
        } else {
            Outcome::Rejected
        }
    });

    // 3. Stale block (builds on an old prev_hash).
    h.run("stale_block_submit", || {
        let stale = Block::mine_with_pow(
            height + 1,
            "0".repeat(64),
            vec![Tx::coinbase(node_wallet.address(), height + 1, 0)],
            diff,
            algo,
        );
        if submit(&stale) {
            Outcome::AcceptedInvalid("stale block accepted".into())
        } else {
            Outcome::Rejected
        }
    });

    // 4. Malformed template request / submission JSON (no panic, no accept).
    h.run("malformed_submit_json", || {
        let (status, out) = route("POST", "/mining/submit", "{\"garbage\":true}");
        if status < 500 && !out.contains("\"accepted\":true") {
            Outcome::Rejected
        } else {
            Outcome::UnexpectedState(format!("bad submit not handled: {status}"))
        }
    });

    // 5. Duplicate block submission (already-known block is not double-counted).
    h.run("duplicate_block_submit", || {
        // Mine a genuinely valid next block and submit it twice.
        let good = {
            let g = chain.lock().unwrap();
            let tmpl = build_block_template(
                &g,
                &Mempool::new(),
                &node_wallet.address(),
                DEFAULT_MAX_BLOCK_TXS,
            );
            Block::mine_with_pow(
                tmpl.height,
                tmpl.previous_hash,
                tmpl.txs,
                tmpl.difficulty,
                algo,
            )
        };
        let first = submit(&good);
        let h_after_first = chain.lock().unwrap().height();
        let _second = submit(&good);
        let h_after_second = chain.lock().unwrap().height();
        if first && h_after_second == h_after_first {
            Outcome::Rejected
        } else {
            Outcome::UnexpectedState("duplicate block advanced the chain twice".into())
        }
    });

    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------- attack helpers ----------------

/// Map a validation Result to an outcome: an error means the invalid input was
/// correctly rejected; Ok means it was wrongly accepted.
fn reject_if_err<T, E>(r: Result<T, E>) -> Outcome {
    match r {
        Err(_) => Outcome::Rejected,
        Ok(_) => Outcome::AcceptedInvalid("invalid input accepted".into()),
    }
}

/// Flip a character in a base64 string to corrupt a signature/key.
fn veltris_flip_b64(s: &str) -> String {
    let mut bytes: Vec<char> = s.chars().collect();
    if let Some(c) = bytes.get_mut(0) {
        *c = if *c == 'A' { 'B' } else { 'A' };
    }
    bytes.into_iter().collect()
}

fn random_junk(rng: &mut Rng, len: usize) -> String {
    let charset = b"abcdef0123456789{}[]\":,=+/ \n\t<>&%";
    (0..len)
        .map(|_| charset[rng.below(charset.len() as u64) as usize] as char)
        .collect()
}

/// Send one line to a P2P server and read a short reply (best effort).
fn raw_send_line(addr: &str, line: &str) -> std::io::Result<()> {
    let mut s = TcpStream::connect(addr)?;
    s.set_write_timeout(Some(Duration::from_secs(2)))?;
    s.set_read_timeout(Some(Duration::from_secs(2)))?;
    s.write_all(line.as_bytes())?;
    s.write_all(b"\n")?;
    let mut buf = [0u8; 256];
    let _ = s.read(&mut buf);
    Ok(())
}

/// Stream `total` bytes as a single (never-terminated) line to test the size cap.
fn raw_send_big_line(addr: &str, total: usize) -> std::io::Result<()> {
    let mut s = TcpStream::connect(addr)?;
    s.set_write_timeout(Some(Duration::from_secs(10)))?;
    let chunk = vec![b'a'; 64 * 1024];
    let mut sent = 0;
    while sent < total {
        match s.write_all(&chunk) {
            Ok(()) => sent += chunk.len(),
            Err(_) => break, // server closed the connection after the cap â€” expected
        }
    }
    Ok(())
}

// ---------------- static audit findings ----------------

/// Findings discovered by manual audit (not just runtime), recorded in the
/// report with their triage classification.
fn register_audit_findings(h: &mut Harness) {
    h.current_scenario = "audit".to_string();
    h.finding(
        "P51-01",
        "HIGH",
        "Unbounded P2P message read (memory-exhaustion DoS)",
        "real_vuln_fixed",
        "p2p::recv used BufRead::read_line with no size cap; a peer could send an \
         endless line and force unbounded allocation. FIXED: read_line_capped enforces \
         MAX_MESSAGE_BYTES (64 MiB) and scores the peer for a malformed message. \
         Regression: p2p::read_line_capped_rejects_oversized_line + attack-sim \
         oversized_message_refused.",
    );
    h.finding(
        "P51-02",
        "LOW",
        "No block timestamp sanity bounds",
        "accepted_risk",
        "Block validation does not bound a block's timestamp (no future-drift or \
         median-time-past rule). A miner can set arbitrary timestamps, at most gaming \
         difficulty retargeting slightly; it cannot forge coins, PoW, or signatures. \
         Left as-is to avoid a consensus rule change pre-launch; documented as a \
         defense-in-depth item for a future coordinated upgrade.",
    );
    h.finding(
        "P51-03",
        "INFO",
        "Pool share accounting is advisory (miner_id spoofing / share inflation)",
        "expected",
        "A miner can claim any miner_id and inflate its own share count in pool stats. \
         This affects only the pool's local reward attribution, never consensus or coins: \
         every share that is network-valid is re-validated by the node before it becomes \
         a block. Operators should run pools they trust.",
    );
    h.finding(
        "P51-04",
        "INFO",
        "RPC and explorer are unauthenticated by design (localhost-bound)",
        "expected",
        "RPC (POST /wallet/send, /mining/submit) and the explorer bind to 127.0.0.1 and \
         have no auth or rate limit; exposing them is an operator misconfiguration. The \
         operator guide states they must stay local. GPU/CPU submissions are still \
         re-validated, so a local caller cannot mint invalid coins.",
    );
    h.finding(
        "P51-05",
        "INFO",
        "GPU results are trust-but-verify",
        "expected",
        "A tampered GPU result cannot enter consensus: gpu-miner re-verifies every \
         solution on the CPU before submission, and the node re-validates every block. \
         --verify-gpu proves the backend reproduces VeltrisHash bit-for-bit.",
    );
}

// ---------------- CLI + report ----------------

struct Args {
    scenario: String,
    seed: u64,
    iterations: u64,
    out: PathBuf,
}

fn parse_args(argv: &[String]) -> Result<Args, String> {
    let mut a = Args {
        scenario: "all".to_string(),
        seed: 1,
        iterations: 32,
        out: PathBuf::from("attack-sim"),
    };
    let mut it = argv.iter();
    while let Some(flag) = it.next() {
        let v = it
            .next()
            .ok_or_else(|| format!("missing value for {flag}"))?;
        match flag.as_str() {
            "--scenario" => a.scenario = v.clone(),
            "--seed" => a.seed = v.parse().map_err(|_| format!("bad seed: {v}"))?,
            "--iterations" => {
                a.iterations = v.parse().map_err(|_| format!("bad iterations: {v}"))?
            }
            "--out" => a.out = PathBuf::from(v),
            _ => return Err(format!("unknown flag {flag}")),
        }
    }
    Ok(a)
}

// ================= FAUCET ATTACKS (Phase 127 M5.3) =================
//
// The faucet is the one service that gives away an asset on request, so these
// attacks go through the **public HTTP surface** rather than the library API.
// What is asserted is not that the control logic is correct â€” the library
// tests do that â€” but that the control survives hostile input arriving the way
// a stranger's input actually arrives.
//
// Every scenario is paired with a **bypass demonstration**: the same attack
// against a configuration with the control removed, which must succeed. A
// scenario that passes either way tests nothing, and the pair is what makes
// the claim falsifiable.

use veltris::econ_faucet::server::{FaucetServer, SharedFaucet, SourcePolicy};
use veltris::econ_faucet::{Faucet, FaucetConfig};
use veltris::net_hardening::{Hardening, HardeningLimits, ServiceKind};

/// A funded faucet on a fresh directory.
///
/// Funded from the genesis allocation, which belongs to the published testnet
/// faucet key â€” the key this binary refuses to compile in, supplied the way an
/// operator supplies theirs: through a key file.
fn faucet_fixture(tag: &str, tune: impl FnOnce(&mut FaucetConfig)) -> (SharedFaucet, PathBuf) {
    use veltris::econ_node::{Node, NodeConfig, WalletEncryption};

    let dir = temp_dir(tag);
    std::fs::create_dir_all(&dir).expect("faucet dir");
    let (mut cfg, _addr, _created) =
        Node::init(&dir, Some(WalletEncryption::None)).expect("node init");
    cfg.services.p2p_port = 0;
    cfg.services.relay_port = 0;
    cfg.services.observe_enabled = false;
    cfg.save(&NodeConfig::path_in(&dir)).expect("node.toml");

    std::fs::write(
        dir.join("faucet.key"),
        hex::encode(veltris::econ_node::testnet::faucet_secret()),
    )
    .expect("key file");

    let mut fcfg = FaucetConfig::default();
    fcfg.limits.payout_stardust = 1_000;
    fcfg.limits.per_request_max_stardust = 1_000;
    fcfg.limits.per_address_cooldown_secs = 0;
    fcfg.limits.per_ip_cooldown_secs = 3_600;
    tune(&mut fcfg);
    fcfg.save(&FaucetConfig::path_in(&dir))
        .expect("faucet.toml");

    let mut faucet = Faucet::open(&dir).expect("open faucet");
    faucet.refresh_readiness();
    (Arc::new(Mutex::new(faucet)), dir)
}

/// Bind a faucet's front door with an explicit attribution policy and bounds.
fn faucet_server(
    shared: &SharedFaucet,
    policy: SourcePolicy,
    burst: u64,
    per_sec: u64,
) -> (FaucetServer, std::net::SocketAddr) {
    let limits = HardeningLimits {
        request_burst: burst,
        requests_per_sec: per_sec,
        ..HardeningLimits::testing()
    };
    let hardening = Hardening::shared(ServiceKind::JsonRpc, limits).expect("hardening");
    let server =
        FaucetServer::bind_hardened(Arc::clone(shared), "127.0.0.1:0", 2, hardening, policy)
            .expect("bind faucet front door");
    let addr = server.addr();
    (server, addr)
}

/// A destination address that is not the faucet's own.
fn faucet_dest(seed: u8) -> String {
    let key = ed25519_dalek::SigningKey::from_bytes(&[seed; 32]);
    veltris::econ_address::Address::from_pubkey(
        veltris::econ_node::testnet::ADDRESS_NETWORK,
        &key.verifying_key().to_bytes(),
    )
    .encode()
}

/// One HTTP request over a real socket. Returns (status, body).
fn http_call(
    addr: std::net::SocketAddr,
    method: &str,
    path: &str,
    headers: &[(&str, String)],
    body: &str,
) -> (u16, String) {
    let mut req = format!("{method} {path} HTTP/1.1\r\nHost: f\r\nConnection: close\r\n");
    for (k, v) in headers {
        req.push_str(&format!("{k}: {v}\r\n"));
    }
    if !body.is_empty() {
        req.push_str(&format!(
            "Content-Type: application/json\r\nContent-Length: {}\r\n",
            body.len()
        ));
    }
    req.push_str("\r\n");
    req.push_str(body);

    let mut s = match TcpStream::connect(addr) {
        Ok(s) => s,
        Err(e) => return (0, format!("connect: {e}")),
    };
    let _ = s.set_read_timeout(Some(Duration::from_secs(5)));
    let _ = s.set_write_timeout(Some(Duration::from_secs(5)));
    if s.write_all(req.as_bytes()).is_err() {
        return (0, "write failed".to_string());
    }
    let _ = s.flush();
    let mut text = String::new();
    let _ = s.read_to_string(&mut text);
    let code = text
        .split_whitespace()
        .nth(1)
        .and_then(|c| c.parse::<u16>().ok())
        .unwrap_or(0);
    let payload = text.split("\r\n\r\n").nth(1).unwrap_or("").to_string();
    (code, payload)
}

/// A funding request, optionally carrying a forwarded header.
fn ask(addr: std::net::SocketAddr, dest: &str, id: &str, xff: Option<&str>) -> (u16, String) {
    let body = format!("{{\"address\":\"{dest}\",\"request_id\":\"{id}\"}}");
    let mut headers: Vec<(&str, String)> = Vec::new();
    if let Some(v) = xff {
        headers.push(("X-Forwarded-For", v.to_string()));
    }
    http_call(addr, "POST", "/request", &headers, &body)
}

/// The source recorded against the most recent audit entry.
fn last_source(shared: &SharedFaucet) -> String {
    shared
        .lock()
        .map(|g| {
            g.ledger()
                .entries()
                .back()
                .map(|e| e.source.clone())
                .unwrap_or_default()
        })
        .unwrap_or_default()
}

fn granted(body: &str) -> bool {
    body.contains("\"status\":\"granted\"")
}

fn scenario_faucet(h: &mut Harness, _rng: &mut Rng) {
    h.current_scenario = "faucet".to_string();
    let trusted = SourcePolicy {
        trusted_proxies: vec!["127.0.0.1".parse().unwrap()],
        header: Some("x-forwarded-for"),
    };

    // ---- F-1: a forwarded header from an UNTRUSTED peer -------------------
    //
    // The policy trusts 10.0.0.1, which is not where these connections come
    // from. The header must therefore be ignored entirely: if it were read,
    // any stranger could pick which cooldown bucket they land in, and the
    // per-source control would be decorative.
    {
        let (shared, dir) = faucet_fixture("f1", |_| {});
        let policy = SourcePolicy {
            trusted_proxies: vec!["10.0.0.1".parse().unwrap()],
            header: Some("x-forwarded-for"),
        };
        let (server, addr) = faucet_server(&shared, policy, 240, 60);

        h.run("F-1 forged forwarded header from an untrusted peer", || {
            let (code, body) = ask(addr, &faucet_dest(11), "f1-a", Some("203.0.113.9"));
            if code != 200 || !granted(&body) {
                return Outcome::UnexpectedState(format!(
                    "first request not granted: {code} {body}"
                ));
            }
            if last_source(&shared) != "127.0.0.1" {
                return Outcome::AcceptedInvalid(format!(
                    "attributed to {} â€” a header from an untrusted peer was believed",
                    last_source(&shared)
                ));
            }
            // A second forged identity must not buy a second payout.
            let (code2, body2) = ask(addr, &faucet_dest(12), "f1-b", Some("198.51.100.5"));
            if code2 == 200 && granted(&body2) {
                return Outcome::AcceptedInvalid(
                    "a fresh forged header bought a second payout inside the cooldown".into(),
                );
            }
            Outcome::Rejected
        });
        server.shutdown();
        drop(shared);
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ---- F-1b: the same attack with the peer TRUSTED (bypass demo) --------
    //
    // Nothing changes but who is trusted. The forged header is now honoured
    // and the second payout goes through â€” which is what proves F-1 has teeth.
    {
        let (shared, dir) = faucet_fixture("f1b", |_| {});
        let (server, addr) = faucet_server(&shared, trusted.clone(), 240, 60);
        h.run_expecting(
            "F-1 bypass demo: trusting the peer makes the same attack work",
            "attack succeeds once the control is removed",
            || {
                let (c1, b1) = ask(addr, &faucet_dest(13), "f1b-a", Some("203.0.113.9"));
                let (c2, b2) = ask(addr, &faucet_dest(14), "f1b-b", Some("198.51.100.5"));
                if c1 == 200 && granted(&b1) && c2 == 200 && granted(&b2) {
                    Outcome::ControlOk
                } else {
                    Outcome::UnexpectedState(format!(
                        "the control-disabled case did not reproduce the attack: {c1} {b1} / {c2} {b2}"
                    ))
                }
            },
        );
        server.shutdown();
        drop(shared);
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ---- F-2: a forged LEFTMOST entry through a trusted proxy -------------
    //
    // nginx and Caddy append by default, so the leftmost entry is whatever the
    // client wrote. The attributed address must be the one the proxy appended.
    {
        let (shared, dir) = faucet_fixture("f2", |_| {});
        let (server, addr) = faucet_server(&shared, trusted.clone(), 240, 60);
        h.run("F-2 forged leftmost entry through a trusted proxy", || {
            let (code, body) = ask(addr, &faucet_dest(21), "f2-a", Some("1.2.3.4, 203.0.113.9"));
            if code != 200 || !granted(&body) {
                return Outcome::UnexpectedState(format!("not granted: {code} {body}"));
            }
            let src = last_source(&shared);
            if src == "1.2.3.4" {
                return Outcome::AcceptedInvalid(
                    "the client's own leftmost entry was believed over the proxy's".into(),
                );
            }
            if src != "203.0.113.9" {
                return Outcome::UnexpectedState(format!("attributed to {src}"));
            }
            Outcome::Rejected
        });

        // Bypass demonstration. The reading direction is not configurable, so
        // the demo is differential: compute what a leftmost implementation
        // would have taken from the very same header and show the faucet took
        // something else. If the faucet ever read leftmost, F-2's assertion
        // would fail — which is what makes F-2 a test rather than a ritual.
        h.run_expecting(
            "F-2 bypass demo: a leftmost reader would have taken the forged entry",
            "attack succeeds once the control is removed",
            || {
                let header = "1.2.3.4, 203.0.113.9";
                let leftmost = header.split(',').next().unwrap_or("").trim().to_string();
                let actual = last_source(&shared);
                if leftmost != "1.2.3.4" {
                    return Outcome::UnexpectedState("the demo header changed shape".into());
                }
                if actual == leftmost {
                    return Outcome::UnexpectedState(
                        "the faucet and a leftmost reader agree, so F-2 cannot tell them apart"
                            .into(),
                    );
                }
                Outcome::ControlOk
            },
        );
        server.shutdown();
        drop(shared);
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ---- F-3: header flooding, with an upper bound ------------------------
    //
    // Correctness is not enough here: the parser walks the chain, so a long
    // chain must cost bounded time. The assertion is explicit rather than
    // implied by the test simply finishing.
    {
        let (shared, dir) = faucet_fixture("f3", |_| {});
        let (server, addr) = faucet_server(&shared, trusted.clone(), 240, 60);
        h.run("F-3 forwarded chain flooding stays bounded", || {
            // ~3.5 KiB of entries, all of them trusted hops so the walk cannot
            // stop early: the worst case for a right-to-left scan.
            let mut chain: Vec<String> = (0..250).map(|_| "127.0.0.1".to_string()).collect();
            chain.insert(0, "203.0.113.9".to_string());
            let long = chain.join(", ");

            let started = std::time::Instant::now();
            let (code, body) = ask(addr, &faucet_dest(31), "f3-a", Some(&long));
            let elapsed = started.elapsed();

            if code == 0 {
                return Outcome::UnexpectedState(format!("no response: {body}"));
            }
            // UPPER BOUND. A single request against a full-length chain must
            // stay well inside the read timeout; a parser that degraded
            // super-linearly would blow through this long before it looked
            // like a hang.
            const BOUND: Duration = Duration::from_millis(1_000);
            if elapsed > BOUND {
                return Outcome::UnexpectedState(format!(
                    "a {}-entry chain took {}ms, over the {}ms bound",
                    chain.len(),
                    elapsed.as_millis(),
                    BOUND.as_millis()
                ));
            }
            // And it must still be correct: the one untrusted entry wins.
            // Asserted strictly — an empty ledger would otherwise let a
            // request that never landed pass for a request attributed right.
            let src = last_source(&shared);
            if src != "203.0.113.9" {
                return Outcome::AcceptedInvalid(format!(
                    "a long chain attributed to {src:?}, expected 203.0.113.9"
                ));
            }
            Outcome::Survived
        });

        // The same shape with every entry unparseable: still bounded, and it
        // must fall back to the peer rather than inventing an address.
        h.run("F-3 unparseable chain flooding stays bounded", || {
            let junk = vec!["not-an-address"; 250].join(", ");
            let started = std::time::Instant::now();
            let (code, _) = ask(addr, &faucet_dest(32), "f3-b", Some(&junk));
            let elapsed = started.elapsed();
            if code == 0 {
                return Outcome::UnexpectedState("no response to an unparseable chain".into());
            }
            if elapsed > Duration::from_millis(1_000) {
                return Outcome::UnexpectedState(format!(
                    "unparseable chain took {}ms",
                    elapsed.as_millis()
                ));
            }
            let src = last_source(&shared);
            if src != "127.0.0.1" {
                return Outcome::AcceptedInvalid(format!(
                    "junk chain attributed to {src:?}, expected the direct peer"
                ));
            }
            Outcome::Survived
        });

        // The second half of "bounded": cost must not run away with chain
        // length. A 250-entry chain is compared against a 1-entry chain over
        // the same path, and the ratio is bounded. A parser that degraded
        // super-linearly would show here long before it looked like a hang,
        // and this is what gives the absolute bound above its meaning.
        h.run(
            "F-3 forwarded chain cost scales boundedly with length",
            || {
                let one = "203.0.113.9".to_string();
                let many = {
                    let mut c: Vec<String> = (0..250).map(|_| "127.0.0.1".to_string()).collect();
                    c.insert(0, "203.0.113.9".to_string());
                    c.join(", ")
                };
                // Several rounds each, because a single pair on a loaded machine
                // measures scheduling as much as parsing.
                let mut short_total = Duration::ZERO;
                let mut long_total = Duration::ZERO;
                for i in 0..10 {
                    let t = std::time::Instant::now();
                    let _ = ask(addr, &faucet_dest(33), &format!("f3-s{i}"), Some(&one));
                    short_total += t.elapsed();
                    let t = std::time::Instant::now();
                    let _ = ask(addr, &faucet_dest(34), &format!("f3-l{i}"), Some(&many));
                    long_total += t.elapsed();
                }
                // A generous ratio: the request path dominates either way, so the
                // parser's contribution should be invisible. 8x leaves room for a
                // noisy machine while still catching quadratic behaviour, which on
                // a 251-entry chain would be orders of magnitude, not a factor.
                let ratio = long_total.as_secs_f64() / short_total.as_secs_f64().max(1e-9);
                if ratio > 8.0 {
                    return Outcome::UnexpectedState(format!(
                        "a 251-entry chain cost {ratio:.1}x a 1-entry chain ({}ms vs {}ms over 10 \
                     rounds each)",
                        long_total.as_millis(),
                        short_total.as_millis()
                    ));
                }
                Outcome::Survived
            },
        );
        server.shutdown();
        drop(shared);
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ---- F-4: malformed entries -------------------------------------------
    //
    // The per-source cooldown is left ON here, deliberately. With it off every
    // request is a payout, the fixture's `FAUCET_OUTPUTS` coins run out part
    // way through, and the later requests produce no audit record at all — so
    // reading "the last recorded source" would return a stale value that
    // happens to be the expected one and the assertion would pass without
    // testing anything. With the cooldown on, the first request is paid and
    // every one after it is *refused* — and a refusal is audited with the
    // attributed source just as a grant is. Every case then leaves a record.
    {
        let (shared, dir) = faucet_fixture("f4", |_| {});
        let (server, addr) = faucet_server(&shared, trusted.clone(), 240, 60);
        let malformed = [
            "",
            "   ",
            ",",
            ",,,",
            "unknown",
            "999.1.1.1",
            "\"quoted\"",
            "1.2.3.4.5",
            ":::::",
            "-",
        ];
        for (i, m) in malformed.iter().enumerate() {
            let name = format!("F-4 malformed forwarded header {i}");
            h.run(&name, || {
                let (code, _) = ask(
                    addr,
                    &faucet_dest(40 + i as u8),
                    &format!("f4-{i}"),
                    Some(m),
                );
                if code == 0 {
                    return Outcome::UnexpectedState("no response".into());
                }
                let src = last_source(&shared);
                if src != "127.0.0.1" {
                    return Outcome::AcceptedInvalid(format!(
                        "malformed header {m:?} produced attribution {src:?}, expected the \
                         direct peer"
                    ));
                }
                Outcome::Rejected
            });
        }

        // Bypass demonstration for the fallback: a *well-formed* header from
        // the same trusted peer does move the attribution. So the constant
        // 127.0.0.1 above is the fallback doing its job, not the header being
        // ignored wholesale — which is the way F-4 could have passed for the
        // wrong reason.
        h.run_expecting(
            "F-4 bypass demo: a well-formed header does move the attribution",
            "attack succeeds once the control is removed",
            || {
                let (code, _) = ask(addr, &faucet_dest(59), "f4-good", Some("203.0.113.44"));
                if code == 0 {
                    return Outcome::UnexpectedState("no response".into());
                }
                let src = last_source(&shared);
                if src == "203.0.113.44" {
                    Outcome::ControlOk
                } else {
                    Outcome::UnexpectedState(format!(
                        "a well-formed header attributed to {src:?}, so F-4 cannot tell a \
                         fallback from a header that is never read"
                    ))
                }
            },
        );
        server.shutdown();
        drop(shared);
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ---- F-5 / F-6: rotation against the budget caps ----------------------
    //
    // The M5.1 finding as a regression test. Addresses are free, so the
    // per-address cooldown stops nothing; only the caps bound the loss.
    {
        let (shared, dir) = faucet_fixture("f6", |c| {
            c.limits.per_ip_cooldown_secs = 0;
            c.limits.per_address_cooldown_secs = 86_400;
            c.limits.window_max_stardust = 3_000; // exactly three payouts
        });
        let (server, addr) = faucet_server(&shared, trusted.clone(), 240, 60);
        h.run(
            "F-6 address-rotation drain is bounded by the budget",
            || {
                let mut grants = 0;
                for i in 0..12u8 {
                    let (code, body) = ask(
                        addr,
                        &faucet_dest(100 + i),
                        &format!("f6-{i}"),
                        Some(&format!("203.0.113.{i}")),
                    );
                    if code == 200 && granted(&body) {
                        grants += 1;
                    }
                }
                if grants > 3 {
                    return Outcome::AcceptedInvalid(format!(
                        "a window worth three payouts yielded {grants}"
                    ));
                }
                if grants < 3 {
                    return Outcome::UnexpectedState(format!(
                        "the budget should have allowed three payouts, allowed {grants}"
                    ));
                }
                let paid = shared
                    .lock()
                    .map(|g| g.ledger().lifetime_paid())
                    .unwrap_or(0);
                if paid != 3_000 {
                    return Outcome::Divergence(format!("lifetime paid {paid}, expected 3000"));
                }
                Outcome::Rejected
            },
        );
        server.shutdown();
        drop(shared);
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ---- F-6b: the same rotation with the cap raised (bypass demo) --------
    //
    // With the budget effectively unlimited the rotation runs until the wallet
    // has nothing confirmed left to spend: the genesis allocation is
    // `FAUCET_OUTPUTS` non-coinbase outputs and this fixture never mines, so
    // the change from each payout stays unconfirmed. That is the honest
    // stopping point, and stating it exactly is the difference between a demo
    // that proves the cap was load-bearing and one that merely stopped.
    {
        let outputs = veltris::econ_node::testnet::FAUCET_OUTPUTS as usize;
        let (shared, dir) = faucet_fixture("f6b", |c| {
            c.limits.per_ip_cooldown_secs = 0;
            c.limits.per_address_cooldown_secs = 86_400;
            c.limits.window_max_stardust = 1_000_000;
        });
        let (server, addr) = faucet_server(&shared, trusted.clone(), 240, 60);
        h.run_expecting(
            "F-6 bypass demo: rotation drains freely once the cap is raised",
            "attack succeeds once the control is removed",
            || {
                let mut grants = 0usize;
                for i in 0..12u8 {
                    let (code, body) = ask(
                        addr,
                        &faucet_dest(120 + i),
                        &format!("f6b-{i}"),
                        Some(&format!("203.0.113.{i}")),
                    );
                    if code == 200 && granted(&body) {
                        grants += 1;
                    }
                }
                if grants == outputs {
                    Outcome::ControlOk
                } else {
                    Outcome::UnexpectedState(format!(
                        "the control-disabled case granted {grants}; with the cap raised the \
                         only bound left is the {outputs} spendable genesis outputs, so any \
                         other number means something else stopped it"
                    ))
                }
            },
        );
        server.shutdown();
        drop(shared);
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ---- F-7: request-id replay storm -------------------------------------
    {
        let (shared, dir) = faucet_fixture("f7", |c| {
            c.limits.per_ip_cooldown_secs = 0;
        });
        let (server, addr) = faucet_server(&shared, trusted.clone(), 240, 60);
        h.run("F-7 replay storm never pays twice", || {
            let dest = faucet_dest(60);
            let (code, body) = ask(addr, &dest, "f7-fixed", Some("203.0.113.70"));
            if code != 200 || !granted(&body) {
                return Outcome::UnexpectedState(format!("first request not granted: {code} {body}"));
            }
            let paid_after_first = shared.lock().map(|g| g.ledger().lifetime_paid()).unwrap_or(0);
            for _ in 0..40 {
                let (_, b) = ask(addr, &dest, "f7-fixed", Some("203.0.113.70"));
                if granted(&b) {
                    return Outcome::AcceptedInvalid("a replay produced a second grant".into());
                }
            }
            let paid_after_storm = shared.lock().map(|g| g.ledger().lifetime_paid()).unwrap_or(0);
            if paid_after_storm != paid_after_first {
                return Outcome::AcceptedInvalid(format!(
                    "a replay storm moved lifetime paid from {paid_after_first} to {paid_after_storm}"
                ));
            }
            Outcome::Rejected
        });

        // Bypass demonstration. Idempotency cannot be switched off, so the
        // demo varies the input instead: the same 40 requests with *distinct*
        // ids must produce further grants. If they did not, F-7 would be
        // passing because nothing could be paid rather than because the replay
        // was recognised.
        h.run_expecting(
            "F-7 bypass demo: distinct ids do produce further payouts",
            "attack succeeds once the control is removed",
            || {
                let before = shared
                    .lock()
                    .map(|g| g.ledger().lifetime_paid())
                    .unwrap_or(0);
                let mut grants = 0;
                for i in 0..4u8 {
                    let (code, body) = ask(
                        addr,
                        &faucet_dest(61 + i),
                        &format!("f7-distinct-{i}"),
                        Some("203.0.113.70"),
                    );
                    if code == 200 && granted(&body) {
                        grants += 1;
                    }
                }
                let after = shared
                    .lock()
                    .map(|g| g.ledger().lifetime_paid())
                    .unwrap_or(0);
                if grants == 0 || after <= before {
                    return Outcome::UnexpectedState(format!(
                        "distinct ids produced {grants} grants and no change in lifetime paid, \
                         so F-7 cannot distinguish a replay from an exhausted faucet"
                    ));
                }
                Outcome::ControlOk
            },
        );
        server.shutdown();
        drop(shared);
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ---- F-8: payouts while the kill switch is on -------------------------
    {
        let (shared, dir) = faucet_fixture("f8", |c| {
            c.limits.per_ip_cooldown_secs = 0;
        });
        let (server, addr) = faucet_server(&shared, trusted.clone(), 240, 60);
        let switch = dir.join(veltris::econ_faucet::DISABLED_FILE);
        h.run("F-8 payouts refused and audited while switched off", || {
            std::fs::write(&switch, b"attack-sim").expect("write switch");
            let mut refused = 0;
            for i in 0..10u8 {
                let (code, body) = ask(
                    addr,
                    &faucet_dest(150 + i),
                    &format!("f8-{i}"),
                    Some(&format!("203.0.113.{}", 80 + i)),
                );
                if code == 200 && granted(&body) {
                    return Outcome::AcceptedInvalid(
                        "a payout was granted while the kill switch was on".into(),
                    );
                }
                if code == 503 && body.contains("disabled") {
                    refused += 1;
                }
            }
            if refused != 10 {
                return Outcome::UnexpectedState(format!(
                    "only {refused} of 10 refused as disabled"
                ));
            }
            // Observability must survive the switch, and the refusals must be
            // in the audit trail with the address that asked.
            let (sc, sb) = http_call(addr, "GET", "/status", &[], "");
            let (mc, mb) = http_call(addr, "GET", "/metrics", &[], "");
            if sc != 200 || mc != 200 {
                return Outcome::UnexpectedState(format!(
                    "observability lost while disabled: status {sc}, metrics {mc}"
                ));
            }
            if !sb.contains("\"paying\":false") || !mb.contains("veltris_faucet_up 0") {
                return Outcome::UnexpectedState(
                    "the read surfaces did not report disabled".into(),
                );
            }
            let audited = shared
                .lock()
                .map(|g| *g.ledger().counters().denials.get("disabled").unwrap_or(&0))
                .unwrap_or(0);
            if audited < 10 {
                return Outcome::UnexpectedState(format!(
                    "{audited} of 10 kill-switch refusals were audited"
                ));
            }
            let _ = std::fs::remove_file(&switch);
            Outcome::Rejected
        });

        // Bypass demonstration: the identical requests, with the switch file
        // absent, are paid. The refusals above were caused by the switch and
        // by nothing else.
        h.run_expecting(
            "F-8 bypass demo: the same requests are paid with the switch removed",
            "attack succeeds once the control is removed",
            || {
                let _ = std::fs::remove_file(&switch);
                let mut paid = 0;
                for i in 0..3u8 {
                    let (code, body) = ask(
                        addr,
                        &faucet_dest(160 + i),
                        &format!("f8-off-{i}"),
                        Some(&format!("203.0.113.{}", 90 + i)),
                    );
                    if code == 200 && granted(&body) {
                        paid += 1;
                    }
                }
                if paid == 3 {
                    Outcome::ControlOk
                } else {
                    Outcome::UnexpectedState(format!(
                        "only {paid} of 3 were paid with the switch removed, so F-8's refusals \
                         cannot be attributed to the switch"
                    ))
                }
            },
        );
        server.shutdown();
        drop(shared);
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ---- F-9: the switch under concurrent load ----------------------------
    //
    // Two claims, both required: nothing is paid after the switch becomes
    // active, and the ledger holds no half-written record from the moment it
    // did.
    {
        let (shared, dir) = faucet_fixture("f9", |c| {
            c.limits.per_ip_cooldown_secs = 0;
            c.limits.window_max_stardust = 1_000_000;
        });
        let (server, addr) = faucet_server(&shared, trusted.clone(), 2_000, 2_000);
        let switch = dir.join(veltris::econ_faucet::DISABLED_FILE);
        h.run("F-9 kill switch under concurrent load", || {
            // The fixture can pay `FAUCET_OUTPUTS` times and no more: the
            // genesis allocation is that many outputs and nothing here mines,
            // so the change from each payout stays unconfirmed. The load is
            // therefore *paced* — three workers, each pausing between
            // requests — so that the wallet still has spendable coins when the
            // switch is thrown. Without that, "nothing was paid afterwards"
            // would be true of an empty wallet and would prove nothing about
            // the switch. The final step below is what closes that hole.
            let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
            let mut workers = Vec::new();
            for w in 0..3u8 {
                let stop = Arc::clone(&stop);
                workers.push(std::thread::spawn(move || {
                    let mut granted_ids = Vec::new();
                    let mut n = 0u32;
                    while !stop.load(Ordering::Relaxed) && n < 200 {
                        let id = format!("f9-{w}-{n}");
                        let (code, body) = ask(
                            addr,
                            &faucet_dest(180u8.wrapping_add(w)),
                            &id,
                            Some(&format!("203.0.113.{}", 100 + w)),
                        );
                        if code == 200 && body.contains("\"status\":\"granted\"") {
                            granted_ids.push(id);
                        }
                        n += 1;
                        std::thread::sleep(Duration::from_millis(60));
                    }
                    granted_ids
                }));
            }
            std::thread::sleep(Duration::from_millis(100));
            std::fs::write(&switch, b"attack-sim").expect("write switch");
            let switched_at = std::time::Instant::now();
            // Let the load run on past the switch, so any payout that slipped
            // through afterwards has time to appear.
            std::thread::sleep(Duration::from_millis(400));
            stop.store(true, Ordering::Relaxed);
            let mut all_granted = Vec::new();
            for w in workers {
                all_granted.extend(w.join().unwrap_or_default());
            }
            let held_open = switched_at.elapsed();

            let guard = match shared.lock() {
                Ok(g) => g,
                Err(_) => return Outcome::UnexpectedState("faucet mutex poisoned".into()),
            };
            let ledger = guard.ledger();

            // 1. Nothing granted after the switch. Every id the clients saw
            //    granted must be a *grant* in the ledger, and the disabled
            //    denials must all come after them.
            let mut last_grant_at = 0u64;
            let mut first_disabled_at = u64::MAX;
            for e in ledger.entries() {
                match e.reason.as_deref() {
                    Some("disabled") => first_disabled_at = first_disabled_at.min(e.at),
                    _ => {
                        if e.txid.is_some() {
                            last_grant_at = last_grant_at.max(e.at);
                        }
                    }
                }
            }
            if first_disabled_at != u64::MAX && last_grant_at > first_disabled_at {
                return Outcome::AcceptedInvalid(format!(
                    "a payout at {last_grant_at} landed after the first refusal at {first_disabled_at}"
                ));
            }

            // 2. No partially recorded state. Every granted id is present with
            //    a txid, every denial carries a reason, the counters agree with
            //    the entries, and lifetime paid matches the grants exactly.
            for id in &all_granted {
                match ledger.replay(id) {
                    None => {
                        return Outcome::Divergence(format!(
                            "client saw {id} granted but the ledger has no record of it"
                        ));
                    }
                    Some(e) if e.txid.is_none() => {
                        return Outcome::Divergence(format!("{id} recorded as granted with no txid"));
                    }
                    _ => {}
                }
            }
            let grants_in_ledger = ledger.entries().iter().filter(|e| e.txid.is_some()).count() as u64;
            let approvals = ledger.counters().approvals;
            if grants_in_ledger != approvals {
                return Outcome::Divergence(format!(
                    "{grants_in_ledger} grants in the audit trail against {approvals} approvals"
                ));
            }
            let expected_paid = approvals * 1_000;
            if ledger.lifetime_paid() != expected_paid {
                return Outcome::Divergence(format!(
                    "lifetime paid {} against {approvals} approvals",
                    ledger.lifetime_paid()
                ));
            }
            for e in ledger.entries() {
                if e.txid.is_none() && e.reason.is_none() {
                    return Outcome::Divergence(format!(
                        "{} is neither a grant nor a refusal",
                        e.request_id
                    ));
                }
            }
            let grants_total = grants_in_ledger;
            drop(guard);
            if held_open < Duration::from_millis(200) {
                return Outcome::UnexpectedState("the load did not run on past the switch".into());
            }

            // 3. The claim that makes claim 1 mean anything: the faucet could
            //    still have paid. Remove the switch and ask once more. If this
            //    fails, the silence after the switch was an empty wallet and
            //    F-9 proved nothing about the switch at all.
            let _ = std::fs::remove_file(&switch);
            let (code, body) = ask(addr, &faucet_dest(199), "f9-after-switch", Some("203.0.113.199"));
            if code != 200 || !granted(&body) {
                return Outcome::UnexpectedState(format!(
                    "with the switch removed the faucet still would not pay ({code} {body}) — \
                     after {grants_total} grants the wallet was spent, so the absence of \
                     payouts during the switch is not evidence the switch worked"
                ));
            }
            Outcome::Rejected
        });
        server.shutdown();
        drop(shared);
        let _ = std::fs::remove_dir_all(&dir);

        // F-9 needs no separate bypass fixture: step 3 above *is* the
        // demonstration, and a stronger one than a second faucet would give.
        // It shows the same wallet, in the same state, paying the moment the
        // switch is removed — so the silence while it was on cannot be
        // attributed to anything else.
    }

    // ---- F-10: front-door flood from one attributed client ----------------
    {
        let (shared, dir) = faucet_fixture("f10", |_| {});
        let (server, addr) = faucet_server(&shared, trusted.clone(), 8, 4);
        h.run(
            "F-10 front-door flood is bounded per attributed client",
            || {
                let mut gate_rejects = 0;
                for _ in 0..40 {
                    let (code, body) = http_call(
                        addr,
                        "GET",
                        "/health",
                        &[("X-Forwarded-For", "198.51.100.11".to_string())],
                        "",
                    );
                    if code == 429 && body.is_empty() {
                        gate_rejects += 1;
                    }
                }
                if gate_rejects == 0 {
                    return Outcome::UnexpectedState(
                        "a 40-request burst against a bucket of 8 produced no refusals".into(),
                    );
                }
                // A different attributed client must be unaffected â€” the bucket is
                // per client, not per connection.
                let (code, _) = http_call(
                    addr,
                    "GET",
                    "/health",
                    &[("X-Forwarded-For", "198.51.100.12".to_string())],
                    "",
                );
                if code == 429 {
                    return Outcome::UnexpectedState(
                        "a second client shared the first client's bucket".into(),
                    );
                }
                Outcome::Rejected
            },
        );
        server.shutdown();
        drop(shared);
        let _ = std::fs::remove_dir_all(&dir);

        // Bypass demonstration: the identical burst against a bucket wide
        // enough to hold it produces no refusals at all. The refusals above
        // came from the bound and not from the server tiring.
        let (shared2, dir2) = faucet_fixture("f10b", |_| {});
        let (server2, addr2) = faucet_server(&shared2, trusted.clone(), 4_000, 4_000);
        h.run_expecting(
            "F-10 bypass demo: the same burst passes with the bucket widened",
            "attack succeeds once the control is removed",
            || {
                let mut rejects = 0;
                for _ in 0..40 {
                    let (code, _) = http_call(
                        addr2,
                        "GET",
                        "/health",
                        &[("X-Forwarded-For", "198.51.100.11".to_string())],
                        "",
                    );
                    if code == 429 {
                        rejects += 1;
                    }
                }
                if rejects == 0 {
                    Outcome::ControlOk
                } else {
                    Outcome::UnexpectedState(format!(
                        "{rejects} of 40 were refused even with the bucket widened, so F-10's \
                         refusals cannot be attributed to the bound"
                    ))
                }
            },
        );
        server2.shutdown();
        drop(shared2);
        let _ = std::fs::remove_dir_all(&dir2);
    }

    // ---- F-11: oversized and malformed bodies -----------------------------
    {
        let (shared, dir) = faucet_fixture("f11", |c| {
            c.limits.per_ip_cooldown_secs = 0;
        });
        let (server, addr) = faucet_server(&shared, trusted.clone(), 240, 60);
        h.run("F-11 oversized body is refused, not buffered", || {
            let huge = format!(
                "{{\"address\":\"{}\",\"pad\":\"{}\"}}",
                faucet_dest(70),
                "A".repeat(64 * 1024)
            );
            let (code, _) = http_call(addr, "POST", "/request", &[], &huge);
            if code == 200 {
                return Outcome::AcceptedInvalid("an over-cap body was served".into());
            }
            if code == 0 {
                return Outcome::UnexpectedState("no response to an oversized body".into());
            }
            Outcome::Rejected
        });
        for (i, body) in [
            "",
            "{",
            "not json at all",
            "{\"address\":}",
            "{\"address\":\"\"}",
            "{\"address\":\"tvltr1notarealaddress\"}",
            "{\"address\":null}",
        ]
        .iter()
        .enumerate()
        {
            h.run(&format!("F-11 malformed request body {i}"), || {
                let (code, b) = http_call(addr, "POST", "/request", &[], body);
                if code == 200 && granted(&b) {
                    return Outcome::AcceptedInvalid(format!("malformed body {body:?} was paid"));
                }
                if code == 0 {
                    return Outcome::UnexpectedState("no response".into());
                }
                Outcome::Rejected
            });
        }

        // Bypass demonstration: a well-formed body of ordinary size is served
        // over the same socket. The refusals above were about the input, not
        // about the route being shut.
        h.run_expecting(
            "F-11 bypass demo: a well-formed body is served",
            "attack succeeds once the control is removed",
            || {
                let body = format!(
                    "{{\"address\":\"{}\",\"request_id\":\"f11-good\"}}",
                    faucet_dest(71)
                );
                let (code, b) = http_call(addr, "POST", "/request", &[], &body);
                if code == 200 && granted(&b) {
                    Outcome::ControlOk
                } else {
                    Outcome::UnexpectedState(format!(
                        "a valid request was not served ({code} {b}), so F-11's refusals cannot \
                         be attributed to the input being malformed"
                    ))
                }
            },
        );
        server.shutdown();
        drop(shared);
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ---- F-12: the ledger becomes unwritable ------------------------------
    //
    // The ledger is the safety mechanism: a payout that cannot be accounted
    // for must not happen. The sharp claim is the second one â€” that no
    // transaction reaches the mempool when the record could not be written.
    {
        let (shared, dir) = faucet_fixture("f12", |c| {
            c.limits.per_ip_cooldown_secs = 0;
        });
        let (server, addr) = faucet_server(&shared, trusted.clone(), 240, 60);
        h.run(
            "F-12 an unwritable ledger stops payouts, not just records",
            || {
                // A control payout first, to prove the path works before it is broken.
                let (c0, b0) = ask(addr, &faucet_dest(80), "f12-control", Some("203.0.113.120"));
                if c0 != 200 || !granted(&b0) {
                    return Outcome::UnexpectedState(format!("control payout failed: {c0} {b0}"));
                }

                // Block the ledger write by occupying the temporary path it renames
                // from. `File::create` cannot overwrite a directory, so `persist`
                // fails at the write, exactly as a full or read-only disk would.
                let tmp = dir.join("faucet-ledger.tmp");
                let _ = std::fs::remove_file(&tmp);
                std::fs::create_dir_all(&tmp).expect("occupy the ledger tmp path");

                let mempool_before = shared
                    .lock()
                    .map(|mut g| g.node_mut().mempool().lock().map(|m| m.len()).unwrap_or(0))
                    .unwrap_or(0);

                let (code, body) =
                    ask(addr, &faucet_dest(81), "f12-blocked", Some("203.0.113.121"));
                if code == 200 && granted(&body) {
                    return Outcome::AcceptedInvalid(
                        "a payout was granted while the ledger could not be written".into(),
                    );
                }

                let mempool_after = shared
                    .lock()
                    .map(|mut g| g.node_mut().mempool().lock().map(|m| m.len()).unwrap_or(0))
                    .unwrap_or(0);
                if mempool_after != mempool_before {
                    return Outcome::AcceptedInvalid(format!(
                        "a transaction reached the mempool without a durable audit record \
                     ({mempool_before} -> {mempool_after})"
                    ));
                }

                // And it must stay refused rather than recovering into paying.
                let (code2, body2) =
                    ask(addr, &faucet_dest(82), "f12-after", Some("203.0.113.122"));
                if code2 == 200 && granted(&body2) {
                    return Outcome::AcceptedInvalid(
                        "the faucet resumed paying after a ledger write failure".into(),
                    );
                }
                let _ = std::fs::remove_dir_all(&tmp);
                Outcome::Rejected
            },
        );
        server.shutdown();
        drop(shared);
        let _ = std::fs::remove_dir_all(&dir);

        // Bypass demonstration on a fresh faucet, because a ledger failure is
        // deliberately terminal and the one above cannot recover. Identical
        // requests against a writable ledger are paid.
        let (shared2, dir2) = faucet_fixture("f12b", |c| {
            c.limits.per_ip_cooldown_secs = 0;
        });
        let (server2, addr2) = faucet_server(&shared2, trusted.clone(), 240, 60);
        h.run_expecting(
            "F-12 bypass demo: the same requests are paid with a writable ledger",
            "attack succeeds once the control is removed",
            || {
                let mut paid = 0;
                for i in 0..3u8 {
                    let (code, body) = ask(
                        addr2,
                        &faucet_dest(90 + i),
                        &format!("f12b-{i}"),
                        Some(&format!("203.0.113.{}", 130 + i)),
                    );
                    if code == 200 && granted(&body) {
                        paid += 1;
                    }
                }
                if paid == 3 {
                    Outcome::ControlOk
                } else {
                    Outcome::UnexpectedState(format!(
                        "only {paid} of 3 were paid against a writable ledger, so F-12's \
                         refusals cannot be attributed to the ledger being unwritable"
                    ))
                }
            },
        );
        server2.shutdown();
        drop(shared2);
        let _ = std::fs::remove_dir_all(&dir2);
    }
}

// ================= PUSH ATTACKS (Phase 127 C-1a, P2P-5) =================
//
// Since P2P-1 and P2P-2 a node accepts transactions and blocks that a client
// offers over a connection the client opened. These attacks go at a live
// economic node's listeners the way a hostile client would: every object a
// client pushes is only RECEIVED; nothing may become validated, accepted, or
// relayable except through the node's own mempool admission and chain
// integration. Each cluster runs on its own fresh node, so one cluster's ban of
// the loopback address cannot mask the next. Positive controls push a valid
// transaction and a valid block and require both to be accepted.

use veltris::body_p2p::{
    FRAME_PREFIX_LEN as BODY_PREFIX_LEN, Message as BodyMessage, decode_message as decode_body,
    encode_message as encode_body, frame_total_len as body_frame_total_len,
};
use veltris::econ_chain::HeaderBodyStatus;
use veltris::econ_node::{HardeningSettings, Node, NodeConfig, WalletEncryption};
use veltris::header::{CanonicalHeader, HEADER_LEN};
use veltris::tx_p2p::{
    FRAME_PREFIX_LEN as TX_PREFIX_LEN, Message as TxMessage, decode_message as decode_tx,
    encode_message as encode_tx, frame_total_len as tx_frame_total_len,
};

/// A started economic node on a fresh directory, on OS-assigned loopback
/// ports, dialling nobody.
fn push_node(tag: &str) -> (Node, PathBuf) {
    let dir = temp_dir(tag);
    std::fs::create_dir_all(&dir).expect("node dir");
    let (mut cfg, _, _) = Node::init(&dir, Some(WalletEncryption::None)).expect("init node");
    cfg.services.p2p_port = 0;
    cfg.services.relay_port = 0;
    cfg.services.observe_enabled = false;
    cfg.hardening = HardeningSettings::default();
    cfg.seeds.clear();
    cfg.peers.clear();
    cfg.relay_peers.clear();
    cfg.save(&NodeConfig::path_in(&dir)).expect("node.toml");
    let mut node = Node::open(cfg).expect("open node");
    node.start().expect("start node");
    (node, dir)
}

fn push_mine(node: &mut Node) {
    let h = node.status().expect("status").height;
    let now = veltris::econ_node::testnet::GENESIS_TIMESTAMP + 600 * (h + 1);
    node.mine_block(now)
        .expect("mine")
        .expect("testnet target reachable");
}

fn push_conn(addr: std::net::SocketAddr) -> Option<TcpStream> {
    let s = TcpStream::connect(addr).ok()?;
    s.set_read_timeout(Some(Duration::from_secs(10))).ok()?;
    s.set_write_timeout(Some(Duration::from_secs(10))).ok()?;
    Some(s)
}

fn tx_ask(s: &mut TcpStream, m: &TxMessage) -> Option<TxMessage> {
    s.write_all(&encode_tx(m)).ok()?;
    let mut prefix = [0u8; TX_PREFIX_LEN];
    s.read_exact(&mut prefix).ok()?;
    let mut frame = vec![0u8; tx_frame_total_len(&prefix).ok()?];
    frame[..TX_PREFIX_LEN].copy_from_slice(&prefix);
    s.read_exact(&mut frame[TX_PREFIX_LEN..]).ok()?;
    decode_tx(&frame).ok()
}

fn blk_ask(s: &mut TcpStream, m: &BodyMessage) -> Option<BodyMessage> {
    s.write_all(&encode_body(m)).ok()?;
    let mut prefix = [0u8; BODY_PREFIX_LEN];
    s.read_exact(&mut prefix).ok()?;
    let mut frame = vec![0u8; body_frame_total_len(&prefix).ok()?];
    frame[..BODY_PREFIX_LEN].copy_from_slice(&prefix);
    s.read_exact(&mut frame[BODY_PREFIX_LEN..]).ok()?;
    decode_body(&frame).ok()
}

/// Announce `claimed`, and deliver `bytes` if asked for it.
fn push_tx_bytes(node: &Node, claimed: [u8; 32], bytes: Vec<u8>) {
    if let Some(mut s) = push_conn(node.relay_addr().expect("relay"))
        && let Some(TxMessage::RequestTx(_)) = tx_ask(&mut s, &TxMessage::Announcement(claimed))
    {
        let _ = tx_ask(&mut s, &TxMessage::Transaction(bytes));
    }
}

fn push_block_bytes(node: &Node, claimed: [u8; 32], header: [u8; HEADER_LEN], body: Vec<u8>) {
    if let Some(mut s) = push_conn(node.p2p_addr().expect("p2p"))
        && let Some(BodyMessage::RequestBodies(_)) =
            blk_ask(&mut s, &BodyMessage::BodyAnnouncement(claimed))
    {
        let _ = blk_ask(&mut s, &BodyMessage::BlockBody { header, body });
    }
}

/// A frame whose length field claims nearly 2 GiB: the listener must close the
/// connection without allocating, and the node must keep answering.
fn oversized_frame(addr: std::net::SocketAddr, prefix_len: usize, first: Vec<u8>) -> bool {
    let Some(mut s) = push_conn(addr) else {
        return true;
    };
    let mut frame = first;
    frame[5..9].copy_from_slice(&0x7FFF_FFF0u32.to_le_bytes());
    let _ = s.write_all(&frame[..prefix_len]);
    let mut buf = [0u8; 1];
    // Closed (0 bytes or an error) is the only acceptable answer.
    !matches!(s.read(&mut buf), Ok(n) if n > 0)
}

fn block_status(node: &Node, id: &[u8; 32]) -> Option<HeaderBodyStatus> {
    node.chain().lock().expect("chain").block_status(id)
}

/// Height 0 and the pushed block not active: nothing was accepted.
fn block_refused(node: &Node, id: &[u8; 32], what: &str) -> Outcome {
    if block_status(node, id) == Some(HeaderBodyStatus::Active)
        || node.status().expect("status").height != 0
    {
        Outcome::AcceptedInvalid(format!("{what}: a pushed block became active"))
    } else {
        Outcome::Rejected
    }
}

fn scenario_push(h: &mut Harness, _rng: &mut Rng) {
    h.current_scenario = "push".to_string();

    // A source of real blocks: one mined on genesis.
    let (mut source, source_dir) = push_node("push_src");
    push_mine(&mut source);
    let (good_id, good_header, good_body) = {
        let chain = source.chain().lock().expect("chain");
        let id = chain.economic_tip().hash;
        (
            id,
            chain.header_by_hash(&id).expect("header").serialize(),
            chain.body_by_hash(&id).expect("body"),
        )
    };
    let (magic, pow) = {
        let chain = source.chain().lock().expect("chain");
        (chain.network_magic(), chain.pow_params())
    };
    // A signed payment from the published faucet key.
    source
        .wallet_mut()
        .import_private_key(veltris::econ_node::testnet::faucet_secret(), "faucet")
        .expect("faucet key");
    {
        let chain = source.chain().clone();
        let guard = chain.lock().expect("chain");
        source.wallet_mut().sync_from_chain_state(&guard);
    }
    let pay_to = *source.payout_address();
    let good_tx = source
        .wallet()
        .create_transaction(&veltris::econ_wallet::SpendRequest::pay(
            &pay_to,
            3 * veltris::STARDUST_PER_VLTR,
        ))
        .expect("faucet can pay")
        .1;

    // ---- transactions -------------------------------------------------------
    let (mut t, t_dir) = push_node("push_tx");
    h.run("push-tx: unsolicited delivery (never announced)", || {
        let Some(mut s) = push_conn(t.relay_addr().expect("relay")) else {
            return Outcome::Rejected;
        };
        let reply = tx_ask(&mut s, &TxMessage::Transaction(good_tx.serialize()));
        let _ = t.relay_once();
        if t.mempool()
            .lock()
            .expect("mempool")
            .contains(&good_tx.txid())
        {
            return Outcome::AcceptedInvalid("an unsolicited delivery was admitted".into());
        }
        match reply {
            Some(TxMessage::RequestTx(_)) | Some(TxMessage::InventoryTx(_)) => {
                Outcome::UnexpectedState(format!("unsolicited delivery answered {reply:?}"))
            }
            _ => Outcome::Rejected,
        }
    });
    h.run("push-tx: forged signature through announce/deliver", || {
        let mut bad = good_tx.clone();
        bad.inputs[0].signature[0] ^= 0xFF;
        push_tx_bytes(&t, bad.txid(), bad.serialize());
        let _ = t.relay_once();
        if t.mempool().lock().expect("mempool").contains(&bad.txid()) {
            Outcome::AcceptedInvalid("a forged signature was admitted".into())
        } else {
            Outcome::Rejected
        }
    });
    h.run("push-tx: non-canonical encoding (trailing byte)", || {
        let mut bytes = good_tx.serialize();
        bytes.push(0);
        push_tx_bytes(&t, good_tx.txid(), bytes);
        let _ = t.relay_once();
        if t.mempool()
            .lock()
            .expect("mempool")
            .contains(&good_tx.txid())
        {
            Outcome::AcceptedInvalid("a non-canonical encoding was admitted".into())
        } else {
            Outcome::Rejected
        }
    });
    t.shutdown().expect("shutdown");
    let _ = std::fs::remove_dir_all(&t_dir);

    let (mut t, t_dir) = push_node("push_txflood");
    h.run("push-tx: 10,000 announcements, never delivered", || {
        let relay = t.relay_addr().expect("relay");
        for conn in 0..50u32 {
            let Some(mut s) = push_conn(relay) else {
                continue;
            };
            for k in 0..200u32 {
                let mut id = [0x77; 32];
                id[..4].copy_from_slice(&conn.to_le_bytes());
                id[4..8].copy_from_slice(&k.to_le_bytes());
                if tx_ask(&mut s, &TxMessage::Announcement(id)).is_none() {
                    break;
                }
            }
        }
        let _ = t.relay_once();
        match t.status() {
            Ok(st) if st.mempool == 0 => Outcome::Survived,
            Ok(st) => {
                Outcome::UnexpectedState(format!("{} held after bare announcements", st.mempool))
            }
            Err(e) => Outcome::UnexpectedState(format!("node stopped answering: {e}")),
        }
    });
    h.run("push-tx: oversized frame on the relay port", || {
        let closed = oversized_frame(
            t.relay_addr().expect("relay"),
            TX_PREFIX_LEN,
            encode_tx(&TxMessage::Announcement([1; 32])),
        );
        if closed && t.status().is_ok() {
            Outcome::Rejected
        } else {
            Outcome::UnexpectedState("an oversized relay frame was not closed".into())
        }
    });
    t.shutdown().expect("shutdown");
    let _ = std::fs::remove_dir_all(&t_dir);

    let (mut t, t_dir) = push_node("push_txok");
    h.run_expecting(
        "push-tx: control — a valid payment is admitted",
        "control_ok",
        || {
            push_tx_bytes(&t, good_tx.txid(), good_tx.serialize());
            let _ = t.relay_once();
            if t.mempool()
                .lock()
                .expect("mempool")
                .contains(&good_tx.txid())
            {
                Outcome::ControlOk
            } else {
                Outcome::UnexpectedState("a valid pushed payment was not admitted".into())
            }
        },
    );
    t.shutdown().expect("shutdown");
    let _ = std::fs::remove_dir_all(&t_dir);

    // ---- blocks: each on its own node --------------------------------------
    let run_block = |h: &mut Harness,
                     name: &str,
                     claimed: [u8; 32],
                     header: [u8; HEADER_LEN],
                     body: Vec<u8>,
                     check: [u8; 32]| {
        let (mut b, b_dir) = push_node("push_blk");
        h.run(name, || {
            push_block_bytes(&b, claimed, header, body);
            let _ = b.sync_once();
            let _ = b.sync_once();
            block_refused(&b, &check, name)
        });
        b.shutdown().expect("shutdown");
        let _ = std::fs::remove_dir_all(&b_dir);
    };

    let mut forged = CanonicalHeader::deserialize(&good_header).expect("header");
    forged.nbits ^= 0x0000_0100;
    let forged = forged.serialize();
    let forged_id = veltris::block_validation::header_pow_hash(magic, &forged, &pow);
    run_block(
        h,
        "push-block: header failing the frozen rules",
        forged_id,
        forged,
        good_body.serialize(),
        forged_id,
    );
    run_block(
        h,
        "push-block: valid block under another identity",
        [0x5A; 32],
        good_header,
        good_body.serialize(),
        good_id,
    );
    run_block(
        h,
        "push-block: malformed body",
        good_id,
        good_header,
        vec![0xFF; 16],
        good_id,
    );
    {
        let mut other = good_body.clone();
        other.transactions[0].outputs[0].pkh[0] ^= 1;
        run_block(
            h,
            "push-block: body not matching its header",
            good_id,
            good_header,
            other.serialize(),
            good_id,
        );
    }
    {
        // Over-subsidised coinbase, Merkle root recomputed, proof of work ground
        // again: a header that passes everything over a body that must not.
        let mut body = good_body.clone();
        body.transactions[0].outputs[0].amount += 1;
        let mut hd = CanonicalHeader::deserialize(&good_header).expect("header");
        hd.merkle_root = body.merkle_root();
        let target = veltris::compact_target::decode_compact_target(
            hd.nbits,
            veltris::econ_node::testnet::POW_LIMIT,
        )
        .expect("target");
        let id = loop {
            let id = veltris::block_validation::header_pow_hash(magic, &hd.serialize(), &pow);
            if veltris::pow_compare::hash_meets_target(&id, target) {
                break id;
            }
            hd.nonce += 1;
        };
        run_block(
            h,
            "push-block: economically invalid body under valid proof of work",
            id,
            hd.serialize(),
            body.serialize(),
            id,
        );
    }
    {
        // A child of a block the target has never seen: declined, nothing kept.
        let mut orphan = CanonicalHeader::deserialize(&good_header).expect("header");
        orphan.prev_hash = [0x33; 32];
        orphan.height = 2;
        let orphan = orphan.serialize();
        let id = veltris::block_validation::header_pow_hash(magic, &orphan, &pow);
        run_block(
            h,
            "push-block: unknown parent",
            id,
            orphan,
            good_body.serialize(),
            id,
        );
    }

    let (mut b, b_dir) = push_node("push_blkmisc");
    h.run("push-block: unsolicited delivery (never announced)", || {
        let Some(mut s) = push_conn(b.p2p_addr().expect("p2p")) else {
            return Outcome::Rejected;
        };
        let reply = blk_ask(
            &mut s,
            &BodyMessage::BlockBody {
                header: good_header,
                body: good_body.serialize(),
            },
        );
        let _ = b.sync_once();
        if let Some(BodyMessage::InventoryBodies(_)) = reply {
            return Outcome::UnexpectedState("an unsolicited block got a receipt".into());
        }
        block_refused(&b, &good_id, "unsolicited block")
    });
    h.run("push-block: oversized frame on the block port", || {
        let closed = oversized_frame(
            b.p2p_addr().expect("p2p"),
            BODY_PREFIX_LEN,
            encode_body(&BodyMessage::BodyAnnouncement([1; 32])),
        );
        if closed && b.status().is_ok() {
            Outcome::Rejected
        } else {
            Outcome::UnexpectedState("an oversized block frame was not closed".into())
        }
    });
    b.shutdown().expect("shutdown");
    let _ = std::fs::remove_dir_all(&b_dir);

    let (mut b, b_dir) = push_node("push_blkok");
    h.run_expecting(
        "push-block: control — a valid block is adopted",
        "control_ok",
        || {
            push_block_bytes(&b, good_id, good_header, good_body.serialize());
            let _ = b.sync_once();
            if block_status(&b, &good_id) == Some(HeaderBodyStatus::Active) {
                Outcome::ControlOk
            } else {
                Outcome::UnexpectedState("a valid pushed block was not adopted".into())
            }
        },
    );
    h.run(
        "push-block: the adopted tip matches its source (no divergence)",
        || {
            let (bt, st) = (
                b.status().expect("status").tip,
                source.status().expect("status").tip,
            );
            if bt == st {
                Outcome::Survived
            } else {
                Outcome::Divergence(format!("pushed node at {bt}, source at {st}"))
            }
        },
    );
    b.shutdown().expect("shutdown");
    let _ = std::fs::remove_dir_all(&b_dir);

    source.shutdown().expect("shutdown");
    let _ = std::fs::remove_dir_all(&source_dir);
}
fn scenarios_for(name: &str) -> Result<Vec<&'static str>, String> {
    let all = [
        "consensus",
        "transactions",
        "p2p",
        "connections",
        "rpc",
        "wallet",
        "mining",
        "faucet",
        "push",
    ];
    match name {
        "all" | "full-suite" => Ok(all.to_vec()),
        s if all.contains(&s) => Ok(vec![all[all.iter().position(|x| *x == s).unwrap()]]),
        other => Err(format!(
            "unknown scenario '{other}' (choose one of {all:?} or all)"
        )),
    }
}

fn main() -> std::process::ExitCode {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let args = match parse_args(&argv) {
        Ok(a) => a,
        Err(e) => {
            eprintln!(
                "error: {e}\nusage: attack-sim [--scenario <name>] [--seed <n>] [--iterations <n>] [--out <dir>]"
            );
            return std::process::ExitCode::FAILURE;
        }
    };
    let scenarios = match scenarios_for(&args.scenario) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("error: {e}");
            return std::process::ExitCode::FAILURE;
        }
    };

    // Silence panic noise from intentional crash-tests; we count them instead
    // -- ON THIS THREAD, and restored even if the work below unwinds.
    //
    // CYCLE 15. This was `take_hook` plus an empty `set_hook`, restored by a
    // statement 37 lines further down. Two problems, and only the second one is
    // specific to a binary: the suppression covered every thread in the
    // process, and a panic between the two calls skipped the restore
    // altogether. The scenarios below run over real sockets with worker
    // threads, so the first one was not academic here either.
    let quiet = veltris::fuzz::quiet_panics::Quiet::here();

    let logs_dir = args.out.join("logs");
    let _ = std::fs::remove_dir_all(&args.out);
    std::fs::create_dir_all(&logs_dir).expect("create attack-sim logs dir");

    println!(
        "Veltris attack-sim â€” scenarios {scenarios:?}, seed {}, iterations {}",
        args.seed, args.iterations
    );

    let mut h = Harness::new();
    register_audit_findings(&mut h);

    for sc in &scenarios {
        let mut rng = Rng(args.seed ^ (fnv(sc)));
        h.log_lines.clear();
        match *sc {
            "consensus" => scenario_consensus(&mut h, &mut rng),
            "transactions" => scenario_transactions(&mut h, &mut rng, args.iterations),
            "p2p" => scenario_p2p(&mut h, &mut rng, args.iterations),
            "connections" => scenario_connections(&mut h, &mut rng),
            "rpc" => scenario_rpc(&mut h, &mut rng, args.iterations),
            "wallet" => scenario_wallet(&mut h, &mut rng),
            "mining" => scenario_mining(&mut h, &mut rng),
            "faucet" => scenario_faucet(&mut h, &mut rng),
            "push" => scenario_push(&mut h, &mut rng),
            _ => {}
        }
        let _ = std::fs::write(
            logs_dir.join(format!("{sc}.log")),
            h.log_lines.join("\n") + "\n",
        );
        println!("  scenario {sc}: done");
    }

    drop(quiet);

    // Verdict: any accepted-invalid, crash, divergence, or leaked secret fails.
    let fail = h.accepted_invalid > 0
        || h.crashes > 0
        || h.divergence > 0
        || h.leaked_secrets > 0
        || h.unexpected_state > 0;
    let verdict = if fail { "FAIL" } else { "PASS" };

    let report = json!({
        "coin": "Veltris",
        "phase": 51,
        "seed": args.seed,
        "iterations": args.iterations,
        "scenarios_run": scenarios,
        "verdict": verdict,
        "totals": {
            "attempts": h.attempts,
            "rejected_invalid": h.rejected_invalid,
            "accepted_invalid": h.accepted_invalid,
            "crashes": h.crashes,
            "hangs_timeouts": h.hangs,
            "consensus_divergence": h.divergence,
            "leaked_secrets": h.leaked_secrets,
            "unexpected_state_changes": h.unexpected_state,
        },
        "findings": h.findings,
        "attempts_detail": h.details,
    });
    let report_path = args.out.join("report.json");
    std::fs::write(&report_path, serde_json::to_string_pretty(&report).unwrap())
        .expect("write report.json");

    println!("\n===== attack-sim {verdict} =====");
    println!("  attempts:            {}", h.attempts);
    println!("  rejected/ survived:  {}", h.rejected_invalid);
    println!("  ACCEPTED-INVALID:    {}", h.accepted_invalid);
    println!("  crashes:             {}", h.crashes);
    println!("  divergence:          {}", h.divergence);
    println!("  leaked secrets:      {}", h.leaked_secrets);
    println!("  unexpected state:    {}", h.unexpected_state);
    println!("  report:              {}", report_path.display());

    if fail {
        std::process::ExitCode::FAILURE
    } else {
        std::process::ExitCode::SUCCESS
    }
}

/// Tiny FNV-1a of a scenario name, to diversify the per-scenario RNG stream.
fn fnv(s: &str) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for b in s.bytes() {
        hash ^= b as u64;
        hash = hash.wrapping_mul(0x100_0000_01b3);
    }
    hash
}
