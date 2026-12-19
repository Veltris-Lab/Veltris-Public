//! Tests for the faucet (Phase 126 M3).
//!
//! The abuse controls and the ledger are pure, so most of this needs no node at
//! all — which is the point of having separated deciding from recording.

use super::limits::{Disposition, Ledger, Limits, Pending, Refusal};

fn roomy() -> Limits {
    Limits {
        payout_stardust: 100,
        per_request_max_stardust: 100,
        per_address_cooldown_secs: 60,
        per_ip_cooldown_secs: 30,
        window_secs: 600,
        window_max_stardust: 1_000,
        lifetime_max_stardust: 10_000,
        audit_retention: 128,
        // Comfortably longer than the cooldowns above, so retention is never
        // what a test about something else trips over.
        audit_max_age_secs: 86_400,
    }
}

fn grant(l: &mut Ledger, now: u64, id: &str, addr: &str, ip: &str, amount: u64, limits: &Limits) {
    l.record_grant(
        now,
        id,
        addr,
        ip,
        amount,
        Pending {
            request_id: id.to_string(),
            txid: format!("tx{id}"),
            raw: "00".to_string(),
            at: now,
            readmits: 0,
        },
        limits,
    );
}

#[test]
fn a_fresh_request_is_allowed_and_the_same_address_then_waits() {
    let limits = roomy();
    let mut l = Ledger::default();
    assert!(l.decide(1_000, "addr1", "ip1", 100, &limits).is_ok());
    grant(&mut l, 1_000, "r1", "addr1", "ip1", 100, &limits);

    // Same address, different source: the address cooldown still applies.
    match l.decide(1_010, "addr1", "ip2", 100, &limits) {
        Err(Refusal::AddressCooldown { retry_after_secs }) => assert_eq!(retry_after_secs, 50),
        other => panic!("expected an address cooldown, got {other:?}"),
    }
    // Different address, same source: the source cooldown applies.
    match l.decide(1_010, "addr2", "ip1", 100, &limits) {
        Err(Refusal::IpCooldown { retry_after_secs }) => assert_eq!(retry_after_secs, 20),
        other => panic!("expected a source cooldown, got {other:?}"),
    }
    // Both clear once the longer cooldown has passed.
    assert!(l.decide(1_061, "addr1", "ip1", 100, &limits).is_ok());
}

#[test]
fn a_retry_is_replayed_rather_than_paid_again() {
    // The requirement that matters most: asking twice with one id must not
    // produce two payouts, and must return the first answer rather than a
    // cooldown refusal -- "did my request go through?" deserves the truth.
    let limits = roomy();
    let mut l = Ledger::default();
    grant(&mut l, 1_000, "req-a", "addr1", "ip1", 100, &limits);

    let replayed = l.replay("req-a").expect("the first answer is remembered");
    assert_eq!(replayed.txid.as_deref(), Some("txreq-a"));
    assert_eq!(replayed.disposition, Disposition::Granted);
    assert_eq!(replayed.amount, 100);
    assert_eq!(replayed.address, "addr1");

    // And an id never seen is not remembered.
    assert!(l.replay("req-b").is_none());
    // Exactly one payout is on the books.
    assert_eq!(l.lifetime_paid(), 100);
    assert_eq!(l.counters().approvals, 1);
}

#[test]
fn the_rolling_window_refuses_and_then_refills() {
    let mut limits = roomy();
    limits.window_max_stardust = 250;
    limits.per_address_cooldown_secs = 0;
    limits.per_ip_cooldown_secs = 0;
    let mut l = Ledger::default();
    grant(&mut l, 1_000, "a", "x", "i", 100, &limits);
    grant(&mut l, 1_001, "b", "y", "i", 100, &limits);
    // A third would exceed 250.
    match l.decide(1_002, "z", "i", 100, &limits) {
        Err(Refusal::WindowExhausted { retry_after_secs }) => assert!(retry_after_secs > 0),
        other => panic!("expected the window to be spent, got {other:?}"),
    }
    // Once the first two age out, it refills.
    assert!(
        l.decide(1_000 + limits.window_secs + 1, "z", "i", 100, &limits)
            .is_ok()
    );
}

#[test]
fn the_lifetime_budget_is_reported_ahead_of_the_window() {
    // Lifetime never refills, so telling a caller to come back later when the
    // real answer is "never" would be a lie.
    let mut limits = roomy();
    limits.lifetime_max_stardust = 150;
    limits.window_max_stardust = 100;
    limits.per_address_cooldown_secs = 0;
    limits.per_ip_cooldown_secs = 0;
    let mut l = Ledger::default();
    grant(&mut l, 1_000, "a", "x", "i", 100, &limits);
    assert_eq!(
        l.decide(1_001, "y", "i", 100, &limits),
        Err(Refusal::LifetimeExhausted)
    );
}

#[test]
fn a_clock_that_moves_backwards_does_not_grant() {
    let limits = roomy();
    let mut l = Ledger::default();
    grant(&mut l, 5_000, "a", "x", "i", 100, &limits);
    // "now" earlier than the recorded grant must not read as an expired
    // cooldown -- that is a free payout for anyone who can skew a clock.
    match l.decide(4_000, "x", "j", 100, &limits) {
        Err(Refusal::AddressCooldown { retry_after_secs }) => {
            assert_eq!(retry_after_secs, limits.per_address_cooldown_secs)
        }
        other => panic!("expected a full cooldown, got {other:?}"),
    }
}

#[test]
fn an_oversized_request_is_refused_before_anything_else() {
    let limits = roomy();
    let l = Ledger::default();
    assert_eq!(
        l.decide(1_000, "x", "i", 101, &limits),
        Err(Refusal::AmountTooLarge)
    );
}

#[test]
fn denials_are_audited_with_a_reason() {
    let limits = roomy();
    let mut l = Ledger::default();
    grant(&mut l, 1_000, "a", "x", "i", 100, &limits);
    let refusal = l.decide(1_001, "x", "i", 100, &limits).unwrap_err();
    l.record_denial(1_001, "b", "x", "i", 100, &refusal, &limits);

    let entry = l.replay("b").expect("the denial is recorded");
    assert_eq!(entry.disposition, Disposition::Denied);
    assert_eq!(entry.reason.as_deref(), Some("address_cooldown"));
    assert_eq!(entry.txid, None);
    assert_eq!(*l.counters().denials.get("address_cooldown").unwrap(), 1);
}

#[test]
fn settling_a_payout_moves_it_out_of_pending_and_updates_the_audit() {
    let limits = roomy();
    let mut l = Ledger::default();
    grant(&mut l, 1_000, "a", "x", "i", 100, &limits);
    assert_eq!(l.pending().len(), 1);

    l.settle("a", Disposition::Completed);
    assert!(l.pending().is_empty());
    assert_eq!(l.replay("a").unwrap().disposition, Disposition::Completed);
    assert_eq!(l.counters().completed, 1);
    // The append-only record agrees with the index.
    assert_eq!(
        l.entries().back().unwrap().disposition,
        Disposition::Completed
    );
}

#[test]
fn the_audit_log_is_bounded_by_its_retention() {
    let mut limits = roomy();
    limits.audit_retention = 8;
    limits.per_address_cooldown_secs = 0;
    limits.per_ip_cooldown_secs = 0;
    let mut l = Ledger::default();
    for i in 0..40u64 {
        grant(&mut l, 1_000 + i, &format!("r{i}"), "x", "i", 1, &limits);
    }
    assert_eq!(l.entries().len(), 8, "the audit log must not grow forever");
    // The newest are kept and remain replayable; the oldest are forgotten.
    assert!(l.replay("r39").is_some());
    assert!(l.replay("r0").is_none());
    // Budget accounting is unaffected by retention -- it is not derived from
    // the audit log.
    assert_eq!(l.lifetime_paid(), 40);
}

#[test]
fn a_ledger_round_trips_through_its_file() {
    let limits = roomy();
    let dir = std::env::temp_dir().join(format!(
        "vltr_faucet_ledger_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("ledger.json");

    let mut l = Ledger::default();
    grant(&mut l, 1_000, "a", "x", "i", 100, &limits);
    l.save(&path).expect("save");

    let back = Ledger::load(&path).expect("load");
    assert_eq!(back, l);
    assert_eq!(back.lifetime_paid(), 100);
    assert_eq!(back.pending().len(), 1);
    assert!(back.replay("a").is_some());

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_missing_ledger_is_a_first_run_but_a_corrupt_one_is_not() {
    let dir = std::env::temp_dir().join(format!(
        "vltr_faucet_corrupt_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let missing = dir.join("absent.json");
    assert_eq!(Ledger::load(&missing).unwrap(), Ledger::default());

    // A corrupt ledger must NOT read as a fresh start: that would reset every
    // budget, which is exactly what someone able to corrupt it would want.
    let corrupt = dir.join("corrupt.json");
    std::fs::write(&corrupt, "{ this is not json").unwrap();
    let err = Ledger::load(&corrupt).expect_err("a corrupt ledger must fail loudly");
    assert!(err.contains("Refusing to start"), "{err}");

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn limits_that_could_never_pay_are_refused() {
    let mut l = Limits::default();
    assert!(l.validate().is_ok());

    l.payout_stardust = 0;
    assert!(l.validate().is_err());

    l = Limits::default();
    l.window_max_stardust = l.payout_stardust - 1;
    assert!(
        l.validate().is_err(),
        "a window smaller than one payout can never pay"
    );

    l = Limits::default();
    l.per_request_max_stardust = l.payout_stardust - 1;
    assert!(l.validate().is_err());

    l = Limits::default();
    l.audit_retention = 0;
    assert!(l.validate().is_err());
}

#[test]
fn faucet_configuration_is_validated_and_round_trips() {
    use super::FaucetConfig;
    let cfg = FaucetConfig::default();
    assert!(cfg.validate().is_ok());
    // Off by default: a faucet that pays without the operator saying so would
    // be the wrong default.
    assert!(!cfg.dry_run);
    assert_eq!(cfg.bind, "127.0.0.1");

    let text = toml::to_string_pretty(&cfg).unwrap();
    let back: FaucetConfig = toml::from_str(&text).unwrap();
    assert_eq!(back, cfg);

    let mut bad = cfg.clone();
    bad.bind = "not an address".to_string();
    assert!(bad.validate().is_err());

    let mut bad = cfg.clone();
    bad.max_sync_age_secs = 0;
    assert!(bad.validate().is_err());

    let mut bad = cfg;
    bad.limits.audit_retention = 8;
    assert!(
        bad.validate().is_err(),
        "retention too small to make replay reliable must be refused"
    );
}

#[test]
fn a_key_file_is_the_only_way_in() {
    use super::Faucet;
    let dir = std::env::temp_dir().join(format!(
        "vltr_faucet_key_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    std::fs::create_dir_all(&dir).unwrap();

    // Missing: refused, and the message says there is no fallback.
    let absent = dir.join("absent.key");
    let err = Faucet::read_key(&absent).expect_err("a missing key must refuse");
    assert!(
        format!("{err}").contains("no compiled-in fallback"),
        "{err}"
    );

    // Wrong length: refused.
    let short = dir.join("short.key");
    std::fs::write(&short, "aabb").unwrap();
    assert!(Faucet::read_key(&short).is_err());

    // Not hex: refused.
    let junk = dir.join("junk.key");
    std::fs::write(&junk, "zz".repeat(32)).unwrap();
    assert!(Faucet::read_key(&junk).is_err());

    // Correct: accepted, whitespace and all.
    let good = dir.join("good.key");
    std::fs::write(&good, format!("  {}\n", "11".repeat(32))).unwrap();
    assert_eq!(Faucet::read_key(&good).unwrap(), [0x11u8; 32]);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_request_body_reader_is_bounded_and_unsurprising() {
    use super::server::field;
    assert_eq!(
        field(r#"{"address":"tvltr1abc","request_id":"r-1"}"#, "address").as_deref(),
        Some("tvltr1abc")
    );
    assert_eq!(
        field(
            r#"{"address":"tvltr1abc","request_id":"r-1"}"#,
            "request_id"
        )
        .as_deref(),
        Some("r-1")
    );
    assert_eq!(field(r#"{"address":"x"}"#, "request_id"), None);
    assert_eq!(field("not json at all", "address"), None);
    assert_eq!(field(r#"{"address":}"#, "address"), None);
    // An unterminated string does not run away.
    assert_eq!(field(r#"{"address":"never closed"#, "address"), None);
    // An absurdly long value is refused rather than buffered.
    let long = format!("{{\"address\":\"{}\"}}", "a".repeat(2000));
    assert_eq!(field(&long, "address"), None);
}

#[test]
fn every_outcome_renders_with_a_sensible_status_code() {
    use super::Outcome;
    use super::server::render;
    assert_eq!(
        render(&Outcome::Granted {
            txid: "ab".into(),
            amount: 5
        })
        .code,
        200
    );
    assert_eq!(
        render(&Outcome::DryRun {
            txid: "ab".into(),
            amount: 5
        })
        .code,
        200
    );
    assert_eq!(
        render(&Outcome::Replayed {
            txid: Some("ab".into()),
            disposition: Disposition::Granted
        })
        .code,
        200
    );
    // Refusals are 429 so a client backs off rather than retrying hard.
    assert_eq!(
        render(&Outcome::Refused(Refusal::LifetimeExhausted)).code,
        429
    );
    assert_eq!(
        render(&Outcome::Unavailable {
            state: "synchronizing",
            detail: "catching up".into()
        })
        .code,
        503
    );
    assert_eq!(
        render(&Outcome::BadRequest {
            detail: "nope".into()
        })
        .code,
        400
    );
    // A dry run says so in the body, so a rehearsal can never be mistaken for a
    // payment.
    let dry = render(&Outcome::DryRun {
        txid: "ab".into(),
        amount: 5,
    });
    assert!(dry.body.contains("\"submitted\":false"), "{}", dry.body);
}

// ================== concurrency ==================
//
// The property under test: the whole of replay-check → decide → record →
// persist → submit happens inside ONE acquisition of the faucet mutex, so
// concurrent requests are serialized and cannot both pass a check that only one
// of them fits through. These tests hammer that with real threads rather than
// asserting it from the shape of the code.

/// A faucet on a fresh directory, funded with the published testnet allocation.
///
/// The published faucet secret is a *test fixture* — it is exactly what this
/// binary refuses to compile in, supplied here the way an operator would supply
/// their own: through a key file.
fn funded_faucet(tag: &str) -> (super::server::SharedFaucet, std::path::PathBuf) {
    use crate::econ_node::{Node, NodeConfig};
    use std::sync::{Arc, Mutex};

    let dir = std::env::temp_dir().join(format!(
        "vltr_faucet_{tag}_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();

    let (mut cfg, _addr, _created) =
        Node::init(&dir, Some(crate::econ_node::WalletEncryption::None)).expect("node init");
    cfg.services.p2p_port = 0;
    cfg.services.relay_port = 0;
    cfg.services.observe_enabled = false;
    cfg.hardening = crate::econ_node::config::HardeningSettings::testing();
    cfg.save(&NodeConfig::path_in(&dir)).unwrap();

    // The key file is the only way in.
    std::fs::write(
        dir.join("faucet.key"),
        hex::encode(crate::econ_node::testnet::faucet_secret()),
    )
    .unwrap();

    let mut fcfg = super::FaucetConfig::default();
    fcfg.limits.payout_stardust = 1_000;
    fcfg.limits.per_request_max_stardust = 1_000;
    fcfg.save(&super::FaucetConfig::path_in(&dir)).unwrap();

    let mut faucet = super::Faucet::open(&dir).expect("open the faucet");
    // No peers, so it reports degraded — which still pays, and is the state a
    // single-host test legitimately runs in.
    faucet.refresh_readiness();
    assert!(
        faucet.readiness().may_pay(),
        "the fixture must be in a paying state, was {:?}",
        faucet.readiness()
    );
    (Arc::new(Mutex::new(faucet)), dir)
}

/// A destination that is not the faucet itself.
fn address_from_seed(seed: [u8; 32]) -> String {
    let key = ed25519_dalek::SigningKey::from_bytes(&seed);
    crate::econ_address::Address::from_pubkey(
        crate::econ_node::testnet::ADDRESS_NETWORK,
        &key.verifying_key().to_bytes(),
    )
    .encode()
}

fn some_address() -> String {
    address_from_seed([7u8; 32])
}

#[test]
fn two_requests_with_one_id_cannot_both_submit() {
    let (faucet, dir) = funded_faucet("conc_id");
    let address = some_address();
    let now = 1_000_000u64;
    let body = format!("{{\"address\":\"{address}\",\"request_id\":\"same-id\"}}");

    let mut handles = Vec::new();
    for i in 0..8 {
        let faucet = std::sync::Arc::clone(&faucet);
        let body = body.clone();
        handles.push(std::thread::spawn(move || {
            super::server::route(
                &faucet,
                now,
                "POST",
                "/request",
                &format!("10.0.0.{i}"),
                &body,
            )
            .body
        }));
    }
    let bodies: Vec<String> = handles.into_iter().map(|h| h.join().unwrap()).collect();

    let granted = bodies
        .iter()
        .filter(|b| b.contains("\"status\":\"granted\""))
        .count();
    let replayed = bodies
        .iter()
        .filter(|b| b.contains("\"status\":\"replayed\""))
        .count();
    assert_eq!(
        granted, 1,
        "exactly one of eight concurrent requests with one id may pay: {bodies:?}"
    );
    assert_eq!(
        replayed, 7,
        "the other seven must be replayed, not refused and not paid: {bodies:?}"
    );

    // And the ledger agrees: one grant, one payout, one pending transaction.
    let guard = faucet.lock().unwrap();
    assert_eq!(guard.ledger().counters().approvals, 1);
    assert_eq!(guard.ledger().lifetime_paid(), 1_000);
    assert_eq!(guard.ledger().pending().len(), 1);
    assert_eq!(guard.ledger().counters().idempotent_replays, 7);
    drop(guard);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn two_requests_for_one_address_in_a_cooldown_cannot_both_pass() {
    // Different request ids, so replay cannot be what saves us — the cooldown
    // has to, and it has to be applied before any of the eight can slip past
    // the ledger update.
    let (faucet, dir) = funded_faucet("conc_addr");
    let address = some_address();
    let now = 1_000_000u64;

    let mut handles = Vec::new();
    for i in 0..8 {
        let faucet = std::sync::Arc::clone(&faucet);
        let body = format!("{{\"address\":\"{address}\",\"request_id\":\"id-{i}\"}}");
        handles.push(std::thread::spawn(move || {
            super::server::route(
                &faucet,
                now,
                "POST",
                "/request",
                &format!("10.0.1.{i}"),
                &body,
            )
            .body
        }));
    }
    let bodies: Vec<String> = handles.into_iter().map(|h| h.join().unwrap()).collect();

    let granted = bodies
        .iter()
        .filter(|b| b.contains("\"status\":\"granted\""))
        .count();
    let refused = bodies
        .iter()
        .filter(|b| b.contains("\"status\":\"refused\""))
        .count();
    assert_eq!(
        granted, 1,
        "one address inside one cooldown may be paid once: {bodies:?}"
    );
    assert_eq!(
        granted + refused,
        8,
        "every request must be answered: {bodies:?}"
    );
    assert!(
        bodies
            .iter()
            .any(|b| b.contains("address_cooldown") || b.contains("ip_cooldown")),
        "the refusals must name a cooldown: {bodies:?}"
    );

    let guard = faucet.lock().unwrap();
    assert_eq!(guard.ledger().counters().approvals, 1);
    assert_eq!(guard.ledger().lifetime_paid(), 1_000);
    drop(guard);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_budget_that_fits_one_request_is_not_overspent_by_many() {
    // The sharpest version of the race: a window that admits exactly two
    // payouts, eight concurrent requests, all to different addresses from
    // different sources so no cooldown applies. Only the budget can hold the
    // line.
    let (faucet, dir) = funded_faucet("conc_budget");
    {
        let mut guard = faucet.lock().unwrap();
        let mut cfg = guard.config().clone();
        cfg.limits.per_address_cooldown_secs = 0;
        cfg.limits.per_ip_cooldown_secs = 0;
        cfg.limits.window_max_stardust = 2_000; // exactly two payouts
        guard.set_config_for_test(cfg);
    }
    let now = 1_000_000u64;

    let mut handles = Vec::new();
    for i in 0..8u8 {
        let faucet = std::sync::Arc::clone(&faucet);
        handles.push(std::thread::spawn(move || {
            let address = address_from_seed([100 + i; 32]);
            let body = format!("{{\"address\":\"{address}\",\"request_id\":\"b-{i}\"}}");
            super::server::route(
                &faucet,
                now,
                "POST",
                "/request",
                &format!("10.0.2.{i}"),
                &body,
            )
            .body
        }));
    }
    let bodies: Vec<String> = handles.into_iter().map(|h| h.join().unwrap()).collect();
    let granted = bodies
        .iter()
        .filter(|b| b.contains("\"status\":\"granted\""))
        .count();
    assert_eq!(
        granted, 2,
        "a window worth two payouts must yield exactly two, never more: {bodies:?}"
    );

    let guard = faucet.lock().unwrap();
    assert_eq!(guard.ledger().lifetime_paid(), 2_000);
    assert!(
        guard.ledger().counters().denials.values().sum::<u64>() >= 6,
        "the other six must be recorded as denials"
    );
    drop(guard);

    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------------
// Phase 127 M5 â€” source attribution, the kill switch, and retention
// ---------------------------------------------------------------------------

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use super::server::{SourcePolicy, attribute_source};

fn ip(text: &str) -> IpAddr {
    text.parse().expect("a test address must parse")
}

/// Trusting nobody, which is what an unconfigured faucet does.
fn direct_policy() -> SourcePolicy {
    SourcePolicy::direct()
}

/// Trusting the addresses given, and reading `X-Forwarded-For`.
fn proxy_policy(trusted: &[&str]) -> SourcePolicy {
    SourcePolicy {
        trusted_proxies: trusted.iter().map(|t| ip(t)).collect(),
        header: Some("x-forwarded-for"),
    }
}

#[test]
fn a_direct_connection_is_attributed_to_the_peer() {
    let peer = ip("198.51.100.7");
    assert_eq!(attribute_source(peer, None, &direct_policy()), peer);
    // The header is present but nobody is trusted, so it is not read. This is
    // the shipped default, and the reason an upgrade changes no behaviour.
    assert_eq!(
        attribute_source(peer, Some("203.0.113.9"), &direct_policy()),
        peer,
        "with no trusted proxy the header must be ignored entirely"
    );
}

#[test]
fn a_trusted_proxy_yields_the_client_it_names() {
    let policy = proxy_policy(&["127.0.0.1"]);
    assert_eq!(
        attribute_source(ip("127.0.0.1"), Some("203.0.113.9"), &policy),
        ip("203.0.113.9")
    );
}

#[test]
fn multiple_trusted_hops_are_walked_through_to_the_client() {
    // A client, then two proxies that each appended themselves.
    let policy = proxy_policy(&["127.0.0.1", "10.0.0.1", "10.0.0.2"]);
    assert_eq!(
        attribute_source(
            ip("127.0.0.1"),
            Some("203.0.113.9, 10.0.0.2, 10.0.0.1"),
            &policy
        ),
        ip("203.0.113.9"),
        "every trusted hop must be skipped, however many there are"
    );
}

#[test]
fn a_spoofed_leftmost_address_is_not_believed() {
    // The attack the rightmost rule exists for: the client writes its own
    // header, the proxy appends the address it actually saw. A leftmost reader
    // would return the forgery and let a caller pick its own cooldown bucket.
    let policy = proxy_policy(&["127.0.0.1"]);
    assert_eq!(
        attribute_source(ip("127.0.0.1"), Some("1.2.3.4, 203.0.113.9"), &policy),
        ip("203.0.113.9"),
        "the entry the proxy wrote wins over the entry the client wrote"
    );
    assert_ne!(
        attribute_source(ip("127.0.0.1"), Some("1.2.3.4, 203.0.113.9"), &policy),
        ip("1.2.3.4")
    );
}

#[test]
fn an_untrusted_peer_carrying_a_header_is_ignored() {
    let policy = proxy_policy(&["127.0.0.1"]);
    let attacker = ip("198.51.100.66");
    assert_eq!(
        attribute_source(attacker, Some("203.0.113.9"), &policy),
        attacker,
        "a header is only ever read from an address named in trusted_proxies"
    );
}

#[test]
fn malformed_and_empty_headers_fall_back_to_the_peer() {
    let policy = proxy_policy(&["127.0.0.1"]);
    let peer = ip("127.0.0.1");
    for header in [
        "",
        "   ",
        ",",
        ",,,",
        "unknown",
        "not-an-address",
        "999.1.1.1",
    ] {
        assert_eq!(
            attribute_source(peer, Some(header), &policy),
            peer,
            "header {header:?} must fall back to the direct peer"
        );
    }
    // A usable entry beside an unusable one is still used: a hop that writes
    // "unknown" is common, and is not a reason to discard its neighbours.
    assert_eq!(
        attribute_source(peer, Some("203.0.113.9, unknown"), &policy),
        ip("203.0.113.9")
    );
    // Every entry trusted means no client address is present at all.
    let policy2 = proxy_policy(&["127.0.0.1", "10.0.0.1"]);
    assert_eq!(
        attribute_source(peer, Some("10.0.0.1"), &policy2),
        peer,
        "a chain of nothing but trusted hops names no client"
    );
}

#[test]
fn attribution_handles_both_address_families() {
    let policy = proxy_policy(&["127.0.0.1", "::1"]);
    assert_eq!(
        attribute_source(ip("127.0.0.1"), Some("203.0.113.9"), &policy),
        IpAddr::V4(Ipv4Addr::new(203, 0, 113, 9))
    );
    assert_eq!(
        attribute_source(ip("127.0.0.1"), Some("203.0.113.9:41234"), &policy),
        IpAddr::V4(Ipv4Addr::new(203, 0, 113, 9))
    );
    let expected = IpAddr::V6(Ipv6Addr::new(0x2001, 0xdb8, 0, 0, 0, 0, 0, 1));
    for header in ["2001:db8::1", "[2001:db8::1]", "[2001:db8::1]:41234"] {
        assert_eq!(
            attribute_source(ip("::1"), Some(header), &policy),
            expected,
            "header {header:?} must parse as IPv6"
        );
    }
    assert_eq!(
        attribute_source(ip("2001:db8::99"), Some("203.0.113.9"), &direct_policy()),
        ip("2001:db8::99")
    );
}

#[test]
fn a_header_policy_without_a_trusted_proxy_is_refused() {
    use super::{FaucetConfig, ForwardedHeader};
    let mut cfg = FaucetConfig::default();
    assert!(
        cfg.validate().is_ok(),
        "the default trusts nothing and is valid"
    );
    assert_eq!(cfg.forwarded_header, ForwardedHeader::None);
    assert!(cfg.trusted_proxies.is_empty());

    cfg.forwarded_header = ForwardedHeader::XForwardedFor;
    assert!(
        cfg.validate().is_err(),
        "a header policy with nobody trusted must fail validation, not be ignored"
    );

    cfg.trusted_proxies = vec!["127.0.0.1".to_string()];
    assert!(cfg.validate().is_ok());

    cfg.trusted_proxies = vec!["proxy.example.com".to_string()];
    assert!(
        cfg.validate().is_err(),
        "a hostname could resolve differently later and silently change who is trusted"
    );

    let mut cfg = FaucetConfig::default();
    cfg.front_door.requests_per_sec = 0;
    assert!(cfg.validate().is_err(), "a zero rate would refuse everyone");
}

#[test]
fn a_configuration_written_before_this_change_still_loads() {
    use super::{FaucetConfig, ForwardedHeader};
    // Exactly what `veltris-faucet init` wrote before Phase 127 M5: no
    // trusted_proxies, no forwarded_header, no front_door, no
    // audit_max_age_secs. It must load, and land on the safe defaults.
    let old = "\
key_file = \"faucet.key\"\n\
bind = \"127.0.0.1\"\n\
port = 28450\n\
max_sync_age_secs = 300\n\
pending_expiry_secs = 3600\n\
dry_run = false\n\
\n\
[limits]\n\
payout_stardust = 1000000000\n\
per_request_max_stardust = 1000000000\n\
per_address_cooldown_secs = 86400\n\
per_ip_cooldown_secs = 3600\n\
window_secs = 3600\n\
window_max_stardust = 20000000000\n\
lifetime_max_stardust = 200000000000\n\
audit_retention = 10000\n";
    let cfg: FaucetConfig = toml::from_str(old).expect("an older faucet.toml must still load");
    assert!(cfg.trusted_proxies.is_empty());
    assert_eq!(cfg.forwarded_header, ForwardedHeader::None);
    assert_eq!(cfg.front_door, super::FrontDoor::default());
    assert_eq!(cfg.limits.audit_max_age_secs, 30 * 86_400);
    assert!(cfg.validate().is_ok());
}

#[test]
fn retention_drops_records_past_their_age_and_keeps_the_rest() {
    let mut limits = roomy();
    limits.audit_max_age_secs = 1_000;
    let mut l = Ledger::default();
    for i in 0..5u64 {
        grant(
            &mut l,
            10_000 + i * 500,
            &format!("r{i}"),
            &format!("addr{i}"),
            &format!("10.0.0.{i}"),
            100,
            &limits,
        );
    }
    assert_eq!(l.entries().len(), 5);

    // At 12_000 the records at 10_000, 10_500 and 11_000 are 2000s, 1500s and
    // exactly 1000s old. The boundary is inclusive — a record exactly at the
    // limit is past it — so three go and two stay.
    let dropped = l.prune_audit(12_000, &limits);
    assert_eq!(dropped, 3, "exactly the records past the age must go");
    assert_eq!(l.entries().len(), 2);
    assert!(
        l.replay("r0").is_none(),
        "a dropped record cannot be replayed"
    );
    assert!(l.replay("r4").is_some(), "a kept record still replays");

    // Deterministic: running it again with the same clock changes nothing.
    assert_eq!(l.prune_audit(12_000, &limits), 0);
    assert_eq!(l.entries().len(), 2);

    // Zero means no age bound, and must drop nothing at all.
    limits.audit_max_age_secs = 0;
    assert_eq!(l.prune_audit(9_000_000, &limits), 0);
    assert_eq!(l.entries().len(), 2);

    // A record ahead of the clock is kept, matching the fail-closed treatment
    // a backwards clock gets everywhere else.
    limits.audit_max_age_secs = 1_000;
    assert_eq!(l.prune_audit(0, &limits), 0);
    assert_eq!(l.entries().len(), 2);
}

#[test]
fn a_retention_shorter_than_a_cooldown_is_refused() {
    let mut l = Limits::default();
    l.audit_max_age_secs = l.per_address_cooldown_secs - 1;
    assert!(
        l.validate().is_err(),
        "a record forgotten while its cooldown is still being enforced would let a \
         retry evade the cooldown that refused it"
    );
    l.audit_max_age_secs = l.per_address_cooldown_secs;
    assert!(l.validate().is_ok());
}

#[test]
fn the_kill_switch_refuses_payouts_records_them_and_is_reversible() {
    let (faucet, dir) = funded_faucet("killswitch");
    let address = some_address();
    let now = 1_000_000u64;

    let first = super::server::route(
        &faucet,
        now,
        "POST",
        "/request",
        "203.0.113.1",
        &format!("{{\"address\":\"{address}\",\"request_id\":\"k-1\"}}"),
    );
    assert_eq!(first.code, 200, "{}", first.body);

    // Switch off. Nothing is restarted; the state is recomputed.
    let switch = dir.join(super::DISABLED_FILE);
    std::fs::write(&switch, b"M5 test").unwrap();
    {
        let mut guard = faucet.lock().unwrap();
        guard.refresh_readiness();
        assert!(!guard.readiness().may_pay());
        assert_eq!(guard.readiness().label(), "disabled");
    }

    let denials_before = {
        let guard = faucet.lock().unwrap();
        guard.ledger().counters().denials.values().sum::<u64>()
    };
    let other = address_from_seed([9u8; 32]);
    let refused = super::server::route(
        &faucet,
        now + 1,
        "POST",
        "/request",
        "203.0.113.2",
        &format!("{{\"address\":\"{other}\",\"request_id\":\"k-2\"}}"),
    );
    assert_eq!(refused.code, 503, "{}", refused.body);
    assert!(
        refused.body.contains("\"state\":\"disabled\""),
        "{}",
        refused.body
    );

    // The read routes must keep answering â€” the whole point of a switch that is
    // not "stop the process".
    let status = super::server::route(&faucet, now + 1, "GET", "/status", "203.0.113.2", "");
    assert_eq!(status.code, 200);
    assert!(status.body.contains("\"state\":\"disabled\""));
    assert!(status.body.contains("\"paying\":false"));
    let metrics = super::server::route(&faucet, now + 1, "GET", "/metrics", "203.0.113.2", "");
    assert_eq!(metrics.code, 200);
    assert!(metrics.body.contains("veltris_faucet_up 0"));

    // And the refusal is in the ledger, with the source that asked.
    {
        let guard = faucet.lock().unwrap();
        let denials: u64 = guard.ledger().counters().denials.values().sum();
        assert!(
            denials > denials_before,
            "a kill-switch refusal must be audited, not silently dropped"
        );
        assert_eq!(
            *guard
                .ledger()
                .counters()
                .denials
                .get("disabled")
                .unwrap_or(&0),
            1
        );
        let last = guard.ledger().entries().back().unwrap();
        assert_eq!(last.source, "203.0.113.2");
        assert_eq!(last.reason.as_deref(), Some("disabled"));
    }

    // Reversible without a restart.
    std::fs::remove_file(&switch).unwrap();
    {
        let mut guard = faucet.lock().unwrap();
        guard.refresh_readiness();
        assert!(
            guard.readiness().may_pay(),
            "deleting the file must resume payouts"
        );
    }

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_faucet_opened_with_the_switch_present_starts_disabled() {
    let (faucet, dir) = funded_faucet("killswitch_open");
    drop(faucet);
    std::fs::write(dir.join(super::DISABLED_FILE), b"off").unwrap();
    let f = super::Faucet::open(&dir).expect("open");
    assert_eq!(f.readiness().label(), "disabled");
    assert!(!f.readiness().may_pay());
    drop(f);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_abuse_report_ranks_what_the_audit_trail_holds() {
    let limits = roomy();
    let mut l = Ledger::default();
    grant(&mut l, 1_000, "a1", "addrA", "203.0.113.1", 100, &limits);
    grant(&mut l, 1_010, "a2", "addrB", "203.0.113.1", 100, &limits);
    l.record_denial(
        1_020,
        "a3",
        "addrC",
        "203.0.113.1",
        100,
        &Refusal::IpCooldown {
            retry_after_secs: 5,
        },
        &limits,
    );
    grant(&mut l, 1_030, "b1", "addrD", "198.51.100.2", 100, &limits);

    let r = l.abuse_report(1_100, 0);
    assert_eq!(r.considered, 4);
    assert_eq!(r.sources[0].0, "203.0.113.1", "busiest source ranks first");
    assert_eq!(r.sources[0].1.granted, 2);
    assert_eq!(r.sources[0].1.denied, 1);
    assert_eq!(r.sources[1].0, "198.51.100.2");
    assert_eq!(*r.denials_by_reason.get("ip_cooldown").unwrap(), 1);

    // A window excludes what falls outside it: at 1_100 a 90s window reaches
    // the records at 1_030 and 1_020, and not the two before them.
    let recent = l.abuse_report(1_100, 90);
    assert_eq!(recent.considered, 2, "only the records inside 90s");
}

/// Send one HTTP request over a real socket and read the status line back.
fn http(
    addr: std::net::SocketAddr,
    method: &str,
    path: &str,
    xff: Option<&str>,
    body: &str,
) -> u16 {
    use std::io::{Read, Write};
    let mut s = std::net::TcpStream::connect(addr).expect("connect");
    s.set_read_timeout(Some(std::time::Duration::from_secs(5)))
        .unwrap();
    let mut req = format!("{method} {path} HTTP/1.1\r\nHost: f\r\nConnection: close\r\n");
    if let Some(v) = xff {
        req.push_str(&format!("X-Forwarded-For: {v}\r\n"));
    }
    if !body.is_empty() {
        req.push_str(&format!(
            "Content-Type: application/json\r\nContent-Length: {}\r\n",
            body.len()
        ));
    }
    req.push_str("\r\n");
    req.push_str(body);
    s.write_all(req.as_bytes()).unwrap();
    s.flush().unwrap();
    let mut text = String::new();
    let _ = s.read_to_string(&mut text);
    text.split_whitespace()
        .nth(1)
        .and_then(|c| c.parse().ok())
        .unwrap_or(0)
}

#[test]
fn the_attributed_address_drives_the_cooldown_and_the_front_door_alike() {
    use crate::net_hardening::{Hardening, HardeningLimits, ServiceKind};
    use std::sync::Arc;

    let (faucet, dir) = funded_faucet("attribution_live");
    {
        let mut guard = faucet.lock().unwrap();
        let mut cfg = guard.config().clone();
        // Isolate the source control: the address cooldown must not be what
        // refuses anything here.
        cfg.limits.per_address_cooldown_secs = 0;
        cfg.limits.per_ip_cooldown_secs = 3_600;
        cfg.trusted_proxies = vec!["127.0.0.1".to_string()];
        cfg.forwarded_header = super::ForwardedHeader::XForwardedFor;
        guard.set_config_for_test(cfg);
    }
    // A bucket small enough to reach, and separate from the faucet's own
    // cooldown so the two effects cannot be confused.
    let limits = HardeningLimits {
        request_burst: 3,
        requests_per_sec: 1,
        ..HardeningLimits::testing()
    };
    let hardening = Hardening::shared(ServiceKind::JsonRpc, limits).unwrap();
    let policy = SourcePolicy {
        trusted_proxies: vec![ip("127.0.0.1")],
        header: Some("x-forwarded-for"),
    };
    let http_server = super::server::FaucetServer::bind_hardened(
        Arc::clone(&faucet),
        "127.0.0.1:0",
        2,
        Arc::clone(&hardening),
        policy,
    )
    .expect("bind");
    let addr = http_server.addr();

    // 1. The faucet cooldown keys on the attributed address.
    let a = address_from_seed([21u8; 32]);
    let b = address_from_seed([22u8; 32]);
    let c = address_from_seed([23u8; 32]);
    let code_1 = http(
        addr,
        "POST",
        "/request",
        Some("203.0.113.10"),
        &format!("{{\"address\":\"{a}\",\"request_id\":\"att-1\"}}"),
    );
    assert_eq!(code_1, 200, "the first client must be funded");

    let code_2 = http(
        addr,
        "POST",
        "/request",
        Some("203.0.113.10"),
        &format!("{{\"address\":\"{b}\",\"request_id\":\"att-2\"}}"),
    );
    assert_eq!(
        code_2, 429,
        "the same attributed client must hit its own cooldown"
    );

    let code_3 = http(
        addr,
        "POST",
        "/request",
        Some("203.0.113.11"),
        &format!("{{\"address\":\"{c}\",\"request_id\":\"att-3\"}}"),
    );
    assert_eq!(
        code_3, 200,
        "a different attributed client is a different bucket, even though every \
         one of these connections came from 127.0.0.1"
    );

    // 2. The front-door limiter keys on the same attributed address. Spend one
    //    client's bucket, then show another client is unaffected.
    let mut refused = 0;
    for _ in 0..12 {
        if http(addr, "GET", "/health", Some("198.51.100.5"), "") == 429 {
            refused += 1;
        }
    }
    assert!(
        refused > 0,
        "a burst from one attributed client must reach the front-door limit"
    );
    let other = http(addr, "GET", "/health", Some("198.51.100.6"), "");
    assert_ne!(
        other, 429,
        "a different attributed client must have its own bucket; sharing one would \
         mean the limiter is still keyed on the proxy"
    );

    http_server.shutdown();
    match std::sync::Arc::try_unwrap(faucet) {
        Ok(m) => {
            let f = m.into_inner().unwrap();
            let _ = f.shutdown();
        }
        Err(_) => panic!("a worker outlived the shutdown"),
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// The ledger records the attributed address, not the connection's.
#[test]
fn the_audit_trail_records_the_attributed_client() {
    let (faucet, dir) = funded_faucet("attribution_audit");
    let a = address_from_seed([31u8; 32]);
    let reply = super::server::route(
        &faucet,
        2_000_000,
        "POST",
        "/request",
        // What the worker computed, which behind a proxy is the client rather
        // than the hop.
        "203.0.113.77",
        &format!("{{\"address\":\"{a}\",\"request_id\":\"aud-1\"}}"),
    );
    assert_eq!(reply.code, 200, "{}", reply.body);
    let guard = faucet.lock().unwrap();
    assert_eq!(
        guard.ledger().entries().back().unwrap().source,
        "203.0.113.77"
    );
    drop(guard);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_switch_takes_effect_on_the_next_request_without_waiting_for_a_refresh() {
    // The serve loop is not in this test at all: nothing calls
    // `refresh_readiness`. The switch must still be honoured, because a kill
    // switch whose latency depends on a background loop winning a mutex has a
    // latency nobody can state.
    let (faucet, dir) = funded_faucet("switch_immediate");
    let now = 3_000_000u64;
    let a = address_from_seed([41u8; 32]);
    let b = address_from_seed([42u8; 32]);

    let ok = super::server::route(
        &faucet,
        now,
        "POST",
        "/request",
        "203.0.113.50",
        &format!("{{\"address\":\"{a}\",\"request_id\":\"sw-1\"}}"),
    );
    assert_eq!(ok.code, 200, "{}", ok.body);

    std::fs::write(dir.join(super::DISABLED_FILE), b"off").unwrap();
    let refused = super::server::route(
        &faucet,
        now + 1,
        "POST",
        "/request",
        "203.0.113.51",
        &format!("{{\"address\":\"{b}\",\"request_id\":\"sw-2\"}}"),
    );
    assert_eq!(
        refused.code, 503,
        "the very next request must be refused: {}",
        refused.body
    );
    assert!(refused.body.contains("disabled"), "{}", refused.body);

    // Removing it resumes on the next request, equally without a refresh.
    std::fs::remove_file(dir.join(super::DISABLED_FILE)).unwrap();
    let resumed = super::server::route(
        &faucet,
        now + 2,
        "POST",
        "/request",
        "203.0.113.52",
        &format!("{{\"address\":\"{b}\",\"request_id\":\"sw-3\"}}"),
    );
    assert_eq!(
        resumed.code, 200,
        "the very next request must be served again: {}",
        resumed.body
    );

    let _ = std::fs::remove_dir_all(&dir);
}

// ---- M-1: the operator's key is used but never written ----

#[test]
fn m1_the_operator_key_pays_but_never_reaches_the_node_wallet() {
    use crate::econ_node::testnet;
    use crate::econ_wallet::Wallet;
    use crate::econ_wallet_store::WalletDocument;
    use std::sync::{Arc, Mutex};

    let contains = |hay: &[u8], needle: &[u8]| hay.windows(needle.len()).any(|w| w == needle);
    let secret = testnet::faucet_secret();
    let pkh = crate::authorization::pubkey_hash(
        &ed25519_dalek::SigningKey::from_bytes(&secret)
            .verifying_key()
            .to_bytes(),
    );
    let pay = |faucet: &super::server::SharedFaucet, ip: &str, seed: u8, id: &str| {
        let body = format!(
            "{{\"address\":\"{}\",\"request_id\":\"{id}\"}}",
            address_from_seed([seed; 32])
        );
        super::server::route(faucet, 1_000_000, "POST", "/request", ip, &body).body
    };
    let stop = |faucet: super::server::SharedFaucet| {
        let f = Arc::try_unwrap(faucet)
            .ok()
            .expect("sole owner")
            .into_inner()
            .unwrap();
        f.shutdown().expect("clean shutdown");
    };

    // A: the key file's key signs a payout, and shutdown writes the wallet
    // without it.
    let (faucet, dir) = funded_faucet("m1_custody");
    let answer = pay(&faucet, "10.0.0.1", 21, "m1-a");
    assert!(answer.contains("\"status\":\"granted\""), "{answer}");
    stop(faucet);
    let wallet_path = dir.join("wallet.vwlt");
    let raw = std::fs::read(&wallet_path).unwrap();
    assert!(
        !contains(&raw, &secret),
        "the operator key is not in wallet.vwlt"
    );
    assert!(!WalletDocument::decode(&raw).unwrap().keyring.owns(&pkh));

    // B: restarted with the key file, it pays again.
    let mut again = super::Faucet::open(&dir).expect("reopen with the key file");
    again.refresh_readiness();
    let faucet = Arc::new(Mutex::new(again));
    let answer = pay(&faucet, "10.0.0.2", 22, "m1-b");
    assert!(answer.contains("\"status\":\"granted\""), "{answer}");
    stop(faucet);
    assert!(!contains(&std::fs::read(&wallet_path).unwrap(), &secret));

    // C: without the key file the faucet will not start, and the node's own
    // wallet holds nothing that could spend the faucet's coins.
    std::fs::remove_file(dir.join("faucet.key")).unwrap();
    assert!(super::Faucet::open(&dir).is_err());
    let wallet = Wallet::open(&wallet_path, testnet::ADDRESS_NETWORK, testnet::CHAIN_ID).unwrap();
    assert!(!wallet.owns(&pkh));
    drop(wallet);
    let _ = std::fs::remove_dir_all(&dir);
}

// ---- M-13: the faucet's node wallet may be encrypted ----

/// A faucet directory whose node wallet is created encrypted (synthetic
/// passphrase), with loopback-only test ports and a synthetic key file.
fn encrypted_faucet_dir(tag: &str, passphrase: &[u8]) -> std::path::PathBuf {
    use crate::econ_node::{Node, NodeConfig, WalletEncryption, testnet};
    use crate::econ_wallet_store::Passphrase;
    let dir = std::env::temp_dir().join(format!(
        "vltr_faucet_m13_{tag}_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    let (mut cfg, _, _) = Node::init_for_with(
        &dir,
        &testnet::profile(),
        Some(WalletEncryption::Passphrase),
        Some(Passphrase::for_setting(passphrase.to_vec()).unwrap()),
    )
    .expect("encrypted node init");
    cfg.services.p2p_port = 0;
    cfg.services.relay_port = 0;
    cfg.services.observe_enabled = false;
    cfg.hardening = crate::econ_node::config::HardeningSettings::testing();
    cfg.save(&NodeConfig::path_in(&dir)).unwrap();
    std::fs::write(
        dir.join("faucet.key"),
        hex::encode(testnet::faucet_secret()),
    )
    .unwrap();
    super::FaucetConfig::default()
        .save(&super::FaucetConfig::path_in(&dir))
        .unwrap();
    dir
}

#[test]
fn an_encrypted_faucet_wallet_opens_only_with_its_passphrase() {
    use super::Faucet;
    use crate::econ_node::WalletAccess;
    use crate::econ_wallet_store::Passphrase;
    const PASS: &[u8] = b"synthetic faucet passphrase";
    let dir = encrypted_faucet_dir("enc", PASS);
    let wallet = std::fs::read(dir.join("wallet.vwlt")).unwrap();
    assert_eq!(
        Faucet::wallet_access(&dir).unwrap(),
        WalletAccess::Encrypted
    );
    // No passphrase: refused, never opened as plaintext.
    let e = Faucet::open(&dir)
        .err()
        .expect("refused without a passphrase");
    assert!(format!("{e}").contains("no passphrase was supplied"), "{e}");
    // Wrong passphrase: refused; nothing in the error names it.
    let e = Faucet::open_with(
        &dir,
        Some(Passphrase::for_unlock(b"wrong one".to_vec()).unwrap()),
    )
    .err()
    .expect("a wrong passphrase is refused");
    let shown = format!("{e} {e:?}");
    assert!(shown.contains("did not open the wallet"), "{shown}");
    assert!(
        !shown.contains("wrong one") && !shown.contains("synthetic"),
        "{shown}"
    );
    assert_eq!(std::fs::read(dir.join("wallet.vwlt")).unwrap(), wallet);
    // The right one: the faucet runs, its wallet still encrypted.
    let f = Faucet::open_with(&dir, Some(Passphrase::for_unlock(PASS.to_vec()).unwrap()))
        .expect("opens with its passphrase");
    drop(f);
    assert_eq!(
        crate::econ_node::wallet_policy::wallet_file(&dir.join("wallet.vwlt")),
        Ok(crate::econ_node::WalletFile::Encrypted)
    );
    // The faucet key is a session key: never in the encrypted wallet file.
    let raw = std::fs::read(dir.join("wallet.vwlt")).unwrap();
    let key = crate::econ_node::testnet::faucet_secret();
    assert!(!raw.windows(32).any(|w| w == key));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_plaintext_faucet_wallet_needs_no_passphrase_and_refuses_one() {
    use super::Faucet;
    use crate::econ_node::{Node, NodeConfig, WalletAccess, WalletEncryption};
    use crate::econ_wallet_store::Passphrase;
    let dir = std::env::temp_dir().join(format!(
        "vltr_faucet_m13_plain_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    let (mut cfg, _, _) = Node::init(&dir, Some(WalletEncryption::None)).unwrap();
    cfg.services.p2p_port = 0;
    cfg.services.relay_port = 0;
    cfg.services.observe_enabled = false;
    cfg.hardening = crate::econ_node::config::HardeningSettings::testing();
    cfg.save(&NodeConfig::path_in(&dir)).unwrap();
    std::fs::write(
        dir.join("faucet.key"),
        hex::encode(crate::econ_node::testnet::faucet_secret()),
    )
    .unwrap();
    super::FaucetConfig::default()
        .save(&super::FaucetConfig::path_in(&dir))
        .unwrap();
    assert_eq!(
        Faucet::wallet_access(&dir).unwrap(),
        WalletAccess::Plaintext
    );
    let e = Faucet::open_with(
        &dir,
        Some(Passphrase::for_unlock(b"not needed".to_vec()).unwrap()),
    )
    .err()
    .expect("a passphrase for a plaintext wallet is refused");
    assert!(format!("{e}").contains("not encrypted"), "{e}");
    drop(Faucet::open(&dir).expect("opens without one"));
    let _ = std::fs::remove_dir_all(&dir);
}
