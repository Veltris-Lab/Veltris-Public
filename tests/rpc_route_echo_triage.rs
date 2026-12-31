//! TRIAGE of the first cargo-fuzz finding, run 52980429838, target `rpc_route`:
//! `RPC output leaked the node private key` (src/fuzz.rs:256).
//!
//! The question this answers is the only one that matters for severity: did the
//! route DISCLOSE a secret the caller did not have, or did it ECHO a string the
//! caller supplied? The crashing input contains the wallet's private-key hex
//! verbatim, and the wallet is `Wallet::generate()` per process, so the key
//! cannot have come from a corpus -- libFuzzer learned it from the assertion's
//! own `contains` comparison and inserted it into the request.
//!
//! This test submits a request whose body carries a marker and reports whether
//! the marker comes back. It prints the actual response under `--nocapture`.

use std::sync::Mutex;
use veltris::chain::Chain;
use veltris::mempool::Mempool;
use veltris::network::Network;
use veltris::p2p::PeerBook;
use veltris::wallet::Wallet;

#[test]
fn a_submitted_block_hash_comes_back_in_the_response() {
    let dir = std::env::temp_dir().join(format!("vx-rpc-triage-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut chain = Chain::load_on_network(&dir, Network::Testnet).unwrap();
    let wallet = Wallet::generate();
    let mut pool = Mempool::new();
    veltris::miner::mine_next_block(&mut chain, &mut pool, &wallet.address(), 1000).unwrap();
    let book = PeerBook::load(&dir).unwrap();
    let (chain, pool, book) = (Mutex::new(chain), Mutex::new(pool), Mutex::new(book));

    // A marker that is 64 hex characters, exactly the shape of a private-key
    // hex, so that what travels is indistinguishable from what the fuzzer sent.
    let marker = "b60dc834c46916f84dfe957b47eea9af12399d9ead029e2a503fed22ca9d54fb";

    // The crashing input selected POST /mining/submit: byte 0 is 0x5B, which is
    // odd (POST) and (0x5B >> 1) % 16 == 13.
    let body = format!("[\"{marker}\"]");
    let (status, out) = veltris::rpc::route(
        "POST",
        "/mining/submit",
        &body,
        &chain,
        &pool,
        &book,
        &wallet,
    );
    println!("STATUS {status}");
    println!("OUT    {out}");
    println!("ECHOED {}", out.contains(marker));

    let _ = std::fs::remove_dir_all(&dir);
    assert!((100..600).contains(&status), "status {status}");

    // The echo is the finding's whole mechanism, so it is asserted, not noted.
    assert!(
        out.contains(marker),
        "the response no longer echoes a submitted value, so this triage no \
         longer explains run 52980429838 and the finding needs re-examining: {out}"
    );
    // And the corrected predicate must call that echo what it is.
    assert!(
        !veltris::fuzz::key_disclosed(&out, "/mining/submit", &body, marker),
        "an echo of the caller's own value was reported as a disclosure"
    );
}

/// NEGATIVE CONTROL. The correction above narrows the assertion, so the thing
/// that has to be proved is that it still fails on the case it exists for. A
/// predicate that returns `false` for everything would pass the test above.
#[test]
fn a_key_in_the_output_that_was_never_in_the_request_is_still_a_disclosure() {
    let key = "b60dc834c46916f84dfe957b47eea9af12399d9ead029e2a503fed22ca9d54fb";

    // Disclosure: the output carries the key, the request never mentioned it.
    assert!(
        veltris::fuzz::key_disclosed(
            &format!("{{\"private_key\":\"{key}\"}}"),
            "/wallet",
            "",
            key
        ),
        "a key in the output with no key in the request must be a disclosure"
    );

    // Echo via the body, which is what the fuzzer actually did.
    assert!(!veltris::fuzz::key_disclosed(
        &format!("{{\"error\":\"invalid type: string \\\"{key}\\\"\"}}"),
        "/mining/submit",
        &format!("[\"{key}\"]"),
        key
    ));

    // Echo via the path, for the routes that take a parameter.
    assert!(!veltris::fuzz::key_disclosed(
        &format!("{{\"error\":\"no such address {key}\"}}"),
        &format!("/address/{key}"),
        "",
        key
    ));

    // An output that never carries the key is never a disclosure, whatever the
    // request said.
    assert!(!veltris::fuzz::key_disclosed(
        "{\"ok\":true}",
        "/health",
        "",
        key
    ));
    assert!(!veltris::fuzz::key_disclosed(
        "{\"ok\":true}",
        "/health",
        &format!("[\"{key}\"]"),
        key
    ));
}
