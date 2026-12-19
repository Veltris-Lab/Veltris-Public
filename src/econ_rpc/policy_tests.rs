//! Tests for per-method authorization (M-14).
//!
//! Every refusal test here fails if the authorization call is removed, which is
//! the point: these are the controls Decision 2 asks for, not decoration.

use super::*;

fn anon_remote() -> Caller {
    Caller {
        loopback: false,
        authenticated: false,
        token_configured: false,
    }
}
fn anon_local() -> Caller {
    Caller {
        loopback: true,
        authenticated: false,
        token_configured: false,
    }
}
/// A token is configured on the server, but this request did not present one.
fn unauth_local() -> Caller {
    Caller {
        loopback: true,
        authenticated: false,
        token_configured: true,
    }
}
fn auth_local() -> Caller {
    Caller {
        loopback: true,
        authenticated: true,
        token_configured: true,
    }
}
fn auth_remote() -> Caller {
    Caller {
        loopback: false,
        authenticated: true,
        token_configured: true,
    }
}

fn body(method: &str) -> String {
    format!(r#"{{"jsonrpc":"2.0","id":1,"method":"{method}","params":[]}}"#)
}

// ---------------------------------------------------------------------------
// THE COMPLETENESS CONTROL. Without this the table silently falls behind the
// dispatcher, and an unclassified method is a method nobody decided about.
// ---------------------------------------------------------------------------

/// The dispatcher's own source, read at compile time. Comparing against
/// `METHODS` alone would only prove the table agrees with `help`; this proves it
/// agrees with what actually executes.
const DISPATCHER_SOURCE: &str = include_str!("methods.rs");

/// Method names appearing as `"name" =>` arms in the dispatcher.
fn dispatched_methods() -> Vec<String> {
    let mut out = Vec::new();
    for line in DISPATCHER_SOURCE.lines() {
        let t = line.trim();
        if !t.starts_with('"') {
            continue;
        }
        let Some(rest) = t.strip_prefix('"') else {
            continue;
        };
        let Some(end) = rest.find('"') else { continue };
        let name = &rest[..end];
        if !rest[end + 1..].trim_start().starts_with("=>") {
            continue;
        }
        if name.is_empty() || !name.chars().all(|c| c.is_ascii_lowercase()) {
            continue;
        }
        out.push(name.to_string());
    }
    out.sort();
    out.dedup();
    out
}

#[test]
fn every_dispatched_method_is_classified() {
    let dispatched = dispatched_methods();
    // Guard the guard: if the extraction finds nothing, this test would pass
    // vacuously and the control would be worthless.
    assert!(
        dispatched.len() >= 30,
        "the dispatcher extraction found only {} arms, so this control is not \
         actually reading methods.rs any more: {dispatched:?}",
        dispatched.len()
    );
    let unclassified: Vec<&String> = dispatched
        .iter()
        .filter(|m| classify(m) == MethodClass::Unknown)
        .collect();
    assert!(
        unclassified.is_empty(),
        "these methods are dispatched but not classified, so no one has decided \
         who may call them: {unclassified:?}"
    );
}

#[test]
fn the_table_names_no_method_the_dispatcher_does_not_have() {
    let dispatched = dispatched_methods();
    let surplus: Vec<&str> = METHOD_CLASSES
        .iter()
        .map(|(n, _)| *n)
        .filter(|n| !dispatched.iter().any(|d| d == n))
        .collect();
    assert!(
        surplus.is_empty(),
        "the table classifies methods this node does not serve, so it was \
         written against a different tree: {surplus:?}"
    );
}

#[test]
fn the_table_has_no_duplicate_entries() {
    let mut names: Vec<&str> = METHOD_CLASSES.iter().map(|(n, _)| *n).collect();
    let before = names.len();
    names.sort();
    names.dedup();
    assert_eq!(
        before,
        names.len(),
        "a duplicated entry makes `classify` order-dependent"
    );
}

// ---------------------------------------------------------------------------
// FAIL CLOSED
// ---------------------------------------------------------------------------

#[test]
fn spending_is_refused_when_no_credential_is_configured() {
    let r = authorize_body(
        &body("sendtoaddress"),
        &anon_local(),
        &AccessPolicy::default(),
    );
    assert_eq!(r, Err(PolicyRefusal::NoCredentialConfigured));
}

#[test]
fn the_absence_of_configuration_is_not_read_as_permission() {
    // Every class that requires a credential, with nothing configured.
    let p = AccessPolicy::default();
    for m in [
        "sendtoaddress",
        "getbalance",
        "stop",
        "submitblock",
        "importprivkey",
    ] {
        assert!(
            authorize_body(&body(m), &anon_local(), &p).is_err(),
            "{m} was allowed on a node with no credential configured"
        );
    }
}

#[test]
fn a_configured_credential_that_was_not_presented_is_still_refused() {
    let r = authorize_body(
        &body("sendtoaddress"),
        &unauth_local(),
        &AccessPolicy::default(),
    );
    assert_eq!(r, Err(PolicyRefusal::Unauthenticated));
}

#[test]
fn an_authenticated_remote_caller_cannot_reach_the_wallet() {
    // A token that leaked is not enough to reach a wallet from another host.
    let r = authorize_body(
        &body("sendtoaddress"),
        &auth_remote(),
        &AccessPolicy::default(),
    );
    assert_eq!(r, Err(PolicyRefusal::RemoteNotAllowed));
}

#[test]
fn a_private_key_in_a_request_body_is_refused_in_every_configuration() {
    let p = AccessPolicy::default();
    for c in [
        anon_remote(),
        anon_local(),
        unauth_local(),
        auth_local(),
        auth_remote(),
    ] {
        assert_eq!(
            authorize_body(&body("importprivkey"), &c, &p),
            Err(PolicyRefusal::Forbidden),
            "importprivkey was allowed for {c:?}"
        );
    }
}

#[test]
fn an_unknown_method_is_refused_before_the_dispatcher_would_refuse_it() {
    let r = authorize_body(
        &body("drainwallet"),
        &auth_local(),
        &AccessPolicy::default(),
    );
    assert_eq!(r, Err(PolicyRefusal::UnknownMethod));
}

#[test]
fn an_element_with_no_method_member_is_refused_rather_than_waved_through() {
    let r = authorize_body(
        r#"{"jsonrpc":"2.0","id":1}"#,
        &auth_local(),
        &AccessPolicy::default(),
    );
    assert_eq!(r, Err(PolicyRefusal::UnknownMethod));
}

// ---------------------------------------------------------------------------
// THE POSITIVE PATH. Without these the suite would pass on a server that
// refuses everything, which is not the control anyone wants.
// ---------------------------------------------------------------------------

#[test]
fn an_authenticated_local_caller_may_spend() {
    assert_eq!(
        authorize_body(
            &body("sendtoaddress"),
            &auth_local(),
            &AccessPolicy::default()
        ),
        Ok(())
    );
}

#[test]
fn public_chain_data_stays_public() {
    let p = AccessPolicy::default();
    for m in [
        "getblockcount",
        "getbestblockhash",
        "getblock",
        "getdifficulty",
        "gettxout",
    ] {
        assert_eq!(
            authorize_body(&body(m), &anon_remote(), &p),
            Ok(()),
            "{m} was gated"
        );
    }
}

#[test]
fn liveness_and_network_information_stay_public() {
    let p = AccessPolicy::default();
    for m in [
        "ping",
        "uptime",
        "version",
        "help",
        "getpeerinfo",
        "getmempoolinfo",
    ] {
        assert_eq!(
            authorize_body(&body(m), &anon_remote(), &p),
            Ok(()),
            "{m} was gated"
        );
    }
}

#[test]
fn a_remote_miner_with_a_credential_may_submit() {
    // Mining is credentialled but not loopback-bound: a pool may be elsewhere.
    let p = AccessPolicy::default();
    assert_eq!(
        authorize_body(&body("submitblock"), &auth_remote(), &p),
        Ok(())
    );
    assert_eq!(
        authorize_body(&body("getblocktemplate"), &auth_remote(), &p),
        Ok(())
    );
}

// ---------------------------------------------------------------------------
// WALLET PRIVACY: the two that look like pure codec functions
// ---------------------------------------------------------------------------

#[test]
fn address_inspection_is_wallet_data_because_it_answers_ismine() {
    // `validateaddress` and `decodeaddress` both return
    // `"ismine": n.wallet.owns(..)`, so unauthenticated access is an
    // operator-identification oracle a caller could iterate.
    let p = AccessPolicy::default();
    for m in ["validateaddress", "decodeaddress"] {
        assert_eq!(
            classify(m),
            MethodClass::WalletRead,
            "{m} is not classified as wallet data"
        );
        assert!(
            authorize_body(&body(m), &anon_remote(), &p).is_err(),
            "{m} answered a stranger"
        );
    }
}

// ---------------------------------------------------------------------------
// BATCHES
// ---------------------------------------------------------------------------

fn batch(methods: &[&str]) -> String {
    let parts: Vec<String> = methods
        .iter()
        .enumerate()
        .map(|(i, m)| format!(r#"{{"jsonrpc":"2.0","id":{i},"method":"{m}","params":[]}}"#))
        .collect();
    format!("[{}]", parts.join(","))
}

#[test]
fn a_batch_is_refused_as_a_unit_when_any_element_is_not_allowed() {
    // Partial execution would tell a caller which elements were allowed, and
    // would leave a wallet write inside a partly-refused request.
    let p = AccessPolicy::default();
    let b = batch(&["getblockcount", "ping", "sendtoaddress"]);
    assert_eq!(
        authorize_body(&b, &anon_local(), &p),
        Err(PolicyRefusal::NoCredentialConfigured)
    );
}

#[test]
fn a_batch_over_the_limit_is_refused_without_classifying_its_elements() {
    let p = AccessPolicy::default();
    let names: Vec<&str> = std::iter::repeat_n("ping", p.max_batch + 1).collect();
    assert_eq!(
        authorize_body(&batch(&names), &auth_local(), &p),
        Err(PolicyRefusal::BatchTooLarge)
    );
}

#[test]
fn a_batch_at_the_limit_is_allowed() {
    let p = AccessPolicy::default();
    let names: Vec<&str> = std::iter::repeat_n("ping", p.max_batch).collect();
    assert_eq!(authorize_body(&batch(&names), &anon_remote(), &p), Ok(()));
}

// ---------------------------------------------------------------------------
// THE BODY READER AGREES WITH THE DISPATCHER'S PARSER
// ---------------------------------------------------------------------------

#[test]
fn a_body_that_is_not_json_authorizes_nothing_and_is_handed_on() {
    // The dispatcher owns the -32700 answer. Returning no method names
    // authorizes nothing, which is why handing it on is safe.
    let p = AccessPolicy::default();
    assert_eq!(methods_in_body("not json at all", &p), Ok(Vec::new()));
    assert_eq!(
        authorize_body("not json at all", &anon_remote(), &p),
        Ok(())
    );
}

#[test]
fn a_json_scalar_body_is_refused_rather_than_handed_on() {
    let p = AccessPolicy::default();
    assert_eq!(
        authorize_body("42", &auth_local(), &p),
        Err(PolicyRefusal::MalformedBody)
    );
}

#[test]
fn an_empty_batch_authorizes_nothing() {
    let p = AccessPolicy::default();
    assert_eq!(methods_in_body("[]", &p), Ok(Vec::new()));
}

#[test]
fn a_non_object_element_inside_a_batch_is_refused() {
    let p = AccessPolicy::default();
    let b = r#"[{"jsonrpc":"2.0","id":1,"method":"ping"},7]"#;
    assert_eq!(
        authorize_body(b, &auth_local(), &p),
        Err(PolicyRefusal::UnknownMethod)
    );
}

// ---------------------------------------------------------------------------
// WHAT THE CALLER IS TOLD
// ---------------------------------------------------------------------------

#[test]
fn a_refusal_does_not_say_whether_the_method_exists() {
    // Otherwise refusals map the surface: a caller learns the method list by
    // reading which names come back "unknown" and which "forbidden".
    assert_eq!(
        PolicyRefusal::UnknownMethod.message(),
        PolicyRefusal::Forbidden.message(),
        "the refusal text distinguishes a real method from an invented one"
    );
}

#[test]
fn every_refusal_code_is_distinct_and_outside_the_handler_range() {
    let all = [
        PolicyRefusal::NoCredentialConfigured,
        PolicyRefusal::Unauthenticated,
        PolicyRefusal::RemoteNotAllowed,
        PolicyRefusal::Forbidden,
        PolicyRefusal::UnknownMethod,
        PolicyRefusal::MalformedBody,
        PolicyRefusal::BatchTooLarge,
    ];
    let mut codes: Vec<i64> = all.iter().map(|r| r.code()).collect();
    let n = codes.len();
    codes.sort_unstable();
    codes.dedup();
    assert_eq!(
        codes.len(),
        n,
        "two refusals share a code, so a client cannot tell them apart"
    );
    for c in &codes {
        assert!(
            (-46..=-40).contains(c),
            "code {c} is outside the policy block"
        );
    }
    // A policy refusal must not collide with the JSON-RPC standard range.
    for c in &codes {
        assert!(
            *c > -32000,
            "code {c} collides with the JSON-RPC reserved range"
        );
    }
}

#[test]
fn the_refusal_response_is_well_formed_json_rpc() {
    let s = refusal_response(PolicyRefusal::Unauthenticated);
    let v: serde_json::Value = serde_json::from_str(&s).expect("refusal must be valid JSON");
    assert_eq!(v["jsonrpc"], "2.0");
    assert_eq!(v["error"]["code"], -41);
    assert!(v["id"].is_null());
    // And it must not echo anything from the request.
    assert!(!s.contains("sendtoaddress"));
}

#[test]
fn every_class_and_every_refusal_has_a_distinct_tag() {
    let classes = [
        MethodClass::Node,
        MethodClass::Chain,
        MethodClass::Network,
        MethodClass::WalletRead,
        MethodClass::WalletWrite,
        MethodClass::WalletSecret,
        MethodClass::Mining,
        MethodClass::Admin,
        MethodClass::Unknown,
    ];
    let mut tags: Vec<&str> = classes.iter().map(|c| c.tag()).collect();
    let n = tags.len();
    tags.sort_unstable();
    tags.dedup();
    assert_eq!(tags.len(), n);
}

// ---------------------------------------------------------------------------
// THE SHAPE OF THE POLICY ITSELF
// ---------------------------------------------------------------------------

#[test]
fn the_default_policy_gates_every_class_that_touches_a_wallet() {
    let p = AccessPolicy::default();
    for c in [
        MethodClass::WalletRead,
        MethodClass::WalletWrite,
        MethodClass::WalletSecret,
    ] {
        let r = p.rule(c);
        assert!(r.require_token, "{} does not require a credential", c.tag());
        assert!(
            r.loopback_only,
            "{} is reachable from another host",
            c.tag()
        );
    }
    assert!(p.rule(MethodClass::WalletSecret).always_refuse);
    assert!(p.rule(MethodClass::Unknown).always_refuse);
}

#[test]
fn an_anonymous_caller_is_anonymous_in_every_field() {
    let c = Caller::anonymous();
    assert!(!c.loopback && !c.authenticated && !c.token_configured);
}

#[test]
fn control_a_policy_that_opened_the_wallet_would_be_visible_to_these_tests() {
    // Proves the refusal tests above are testing the check and not a constant:
    // with a deliberately wrong policy the same call succeeds.
    let mut p = AccessPolicy::default();
    p.wallet_write = ClassRule {
        require_token: false,
        loopback_only: false,
        always_refuse: false,
    };
    assert_eq!(
        authorize_body(&body("sendtoaddress"), &anon_remote(), &p),
        Ok(()),
        "the test harness cannot distinguish an open policy from a closed one"
    );
    // And the shipped default is not that policy.
    assert!(AccessPolicy::default().wallet_write.require_token);
}
