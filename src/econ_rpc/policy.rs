//! Per-method authorization for the economic JSON-RPC service.
//!
//! # The gap this closes
//!
//! [`super::methods::dispatch`] is a flat `match` over 36 method names with no
//! notion of a caller. Every arm receives the node directly, so there is no
//! parameter a per-method check could have been written into, and the service
//! has therefore had exactly one access level: whatever the listener's bind
//! address allows. A bound endpoint with no credential served `sendtoaddress`
//! and `stop` to every process that could reach it.
//!
//! The Phase-119 hardening in [`super::server`] is a per-IP token bucket. It
//! answers *how often* an unauthenticated caller may spend. It does not answer
//! *whether*. This module answers *whether*, and it does so before the body is
//! dispatched and before any wallet lock is taken.
//!
//! This is mainnet criterion **M-14**.
//!
//! # Why classes, and not a per-method switch
//!
//! A per-method override is how a wallet-write method ends up open, one careful
//! exception at a time. Methods are classified by *what kind of thing they do*,
//! and the policy has one rule per class. Adding a method means classifying it,
//! and [`tests::every_dispatched_method_is_classified`] fails the build if it is
//! not — the table cannot silently fall behind the dispatcher.
//!
//! # Fail closed, structurally
//!
//! [`Caller::token_configured`] is a separate field from
//! [`Caller::authenticated`] on purpose. When no credential is configured on the
//! server, no request can ever be authenticated, so every class that requires
//! one is refused: **the service is read-only until an operator sets a token,
//! rather than open until they set one.** The absence of configuration is not
//! read as permission.
//!
//! A method name that is not in the table is [`MethodClass::Unknown`], which
//! falls to the strictest rule there is. The dispatcher would also refuse it as
//! method-not-found — but that refusal happens after the body is parsed and
//! after the lock is taken, and a name nobody classified must not be the thing
//! that reaches a wallet.

use serde_json::Value;

/// What kind of thing a method does.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum MethodClass {
    /// Liveness and identity. Tells a caller nothing it could not learn by
    /// connecting.
    Node,
    /// Read-only chain data. Public by nature: a node that refused it could not
    /// serve an explorer or a light wallet, which is the reason to run the
    /// service at all.
    Chain,
    /// Read-only network, mempool and mining information.
    Network,
    /// Read-only WALLET data. Not public: balances, owned outputs and history
    /// identify the operator and their holdings.
    WalletRead,
    /// Changes wallet state, spends, or signs.
    WalletWrite,
    /// Takes a PRIVATE KEY as a parameter. Refused in every configuration.
    ///
    /// A private key in a JSON-RPC body is a secret in the wrong place: it is in
    /// the request body the size guard buffers, in whatever the transport
    /// logged, in a `serde_json::Value` that is not zeroized, and in the process
    /// memory of any dump. The wallet has an import path that does not cross a
    /// socket. This is not a judgement that the handler is wrong — it is a
    /// judgement that the transport is the wrong place for the operation.
    WalletSecret,
    /// Block templates and block submission. A miner, possibly remote.
    Mining,
    /// Ends the node.
    Admin,
    /// Not in the table. Refused, and reported.
    Unknown,
}

impl MethodClass {
    /// A short tag for a log line.
    pub fn tag(self) -> &'static str {
        match self {
            MethodClass::Node => "node",
            MethodClass::Chain => "chain",
            MethodClass::Network => "network",
            MethodClass::WalletRead => "wallet-read",
            MethodClass::WalletWrite => "wallet-write",
            MethodClass::WalletSecret => "wallet-secret",
            MethodClass::Mining => "mining",
            MethodClass::Admin => "admin",
            MethodClass::Unknown => "unknown",
        }
    }
}

/// Every method [`super::methods::dispatch`] answers, with its class.
///
/// Sorted by class then name, so a reader sees a whole class at once and a
/// method added to the wrong class is visible in a diff.
pub const METHOD_CLASSES: &[(&str, MethodClass)] = &[
    // ---------------- node ----------------
    ("help", MethodClass::Node),
    ("ping", MethodClass::Node),
    ("uptime", MethodClass::Node),
    ("version", MethodClass::Node),
    // ---------------- chain (read-only) ----------------
    ("getbestblockhash", MethodClass::Chain),
    ("getblock", MethodClass::Chain),
    ("getblockcount", MethodClass::Chain),
    ("getblockhash", MethodClass::Chain),
    ("getchaininfo", MethodClass::Chain),
    ("getdifficulty", MethodClass::Chain),
    ("getheader", MethodClass::Chain),
    ("getrawtransaction", MethodClass::Chain),
    ("gettxout", MethodClass::Chain),
    // ---------------- network / mempool / mining info (read-only) ----------------
    ("getmempoolinfo", MethodClass::Network),
    ("getmininginfo", MethodClass::Network),
    ("getminingstatus", MethodClass::Network),
    ("getnetworkinfo", MethodClass::Network),
    ("getpeerinfo", MethodClass::Network),
    // ---------------- wallet (read-only) ----------------
    //
    // `validateaddress` and `decodeaddress` look like pure codec functions and
    // are not: both return `"ismine": n.wallet.owns(..)`. An unauthenticated
    // caller could otherwise ask this node whether any address belongs to the
    // operator's wallet, and iterate. That is an operator-identification oracle.
    ("decodeaddress", MethodClass::WalletRead),
    ("getbalance", MethodClass::WalletRead),
    ("getwalletinfo", MethodClass::WalletRead),
    ("listtransactions", MethodClass::WalletRead),
    ("listunspent", MethodClass::WalletRead),
    ("validateaddress", MethodClass::WalletRead),
    // ---------------- wallet (write) ----------------
    ("createrawtransaction", MethodClass::WalletWrite),
    ("getnewaddress", MethodClass::WalletWrite),
    ("importaddress", MethodClass::WalletWrite),
    ("importpubkey", MethodClass::WalletWrite),
    ("rescanblockchain", MethodClass::WalletWrite),
    ("sendrawtransaction", MethodClass::WalletWrite),
    ("sendtoaddress", MethodClass::WalletWrite),
    ("signrawtransaction", MethodClass::WalletWrite),
    // ---------------- wallet (secret in the body) ----------------
    ("importprivkey", MethodClass::WalletSecret),
    // ---------------- mining ----------------
    ("getblocktemplate", MethodClass::Mining),
    ("submitblock", MethodClass::Mining),
    // ---------------- admin ----------------
    ("stop", MethodClass::Admin),
];

/// The class of a method name. Anything absent is [`MethodClass::Unknown`].
pub fn classify(method: &str) -> MethodClass {
    METHOD_CLASSES
        .iter()
        .find(|(name, _)| *name == method)
        .map(|(_, class)| *class)
        .unwrap_or(MethodClass::Unknown)
}

/// What one class requires.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ClassRule {
    /// A credential must have been presented and verified.
    pub require_token: bool,
    /// The peer address must be loopback.
    pub loopback_only: bool,
    /// Refused in every configuration.
    pub always_refuse: bool,
}

impl ClassRule {
    const fn open() -> ClassRule {
        ClassRule {
            require_token: false,
            loopback_only: false,
            always_refuse: false,
        }
    }
    const fn token() -> ClassRule {
        ClassRule {
            require_token: true,
            loopback_only: false,
            always_refuse: false,
        }
    }
    const fn token_local() -> ClassRule {
        ClassRule {
            require_token: true,
            loopback_only: true,
            always_refuse: false,
        }
    }
    const fn never() -> ClassRule {
        ClassRule {
            require_token: true,
            loopback_only: true,
            always_refuse: true,
        }
    }
}

/// The access policy: one rule per class.
///
/// `Default` is the safe policy. It is deliberately not configurable per method.
#[derive(Clone, Copy, Debug)]
pub struct AccessPolicy {
    pub node: ClassRule,
    pub chain: ClassRule,
    pub network: ClassRule,
    pub wallet_read: ClassRule,
    pub wallet_write: ClassRule,
    pub wallet_secret: ClassRule,
    pub mining: ClassRule,
    pub admin: ClassRule,
    /// How many elements a batch may hold. A batch is one HTTP request and one
    /// lock acquisition per element, so an unbounded batch is an amplification:
    /// one admitted request becomes arbitrary work.
    pub max_batch: usize,
}

impl Default for AccessPolicy {
    fn default() -> AccessPolicy {
        AccessPolicy {
            node: ClassRule::open(),
            chain: ClassRule::open(),
            network: ClassRule::open(),
            // Wallet data identifies the operator. Credential AND loopback: a
            // token that leaked is not enough to reach a wallet from elsewhere.
            wallet_read: ClassRule::token_local(),
            wallet_write: ClassRule::token_local(),
            wallet_secret: ClassRule::never(),
            // A pool or miner may legitimately be on another host, so mining is
            // credentialled but not loopback-bound. `submitblock` cannot steal:
            // a block that does not satisfy consensus is refused by
            // `connect_block`, which this layer never bypasses.
            mining: ClassRule::token(),
            admin: ClassRule::token_local(),
            max_batch: 16,
        }
    }
}

impl AccessPolicy {
    /// The rule for a class.
    pub fn rule(&self, class: MethodClass) -> ClassRule {
        match class {
            MethodClass::Node => self.node,
            MethodClass::Chain => self.chain,
            MethodClass::Network => self.network,
            MethodClass::WalletRead => self.wallet_read,
            MethodClass::WalletWrite => self.wallet_write,
            MethodClass::WalletSecret => self.wallet_secret,
            MethodClass::Mining => self.mining,
            MethodClass::Admin => self.admin,
            MethodClass::Unknown => ClassRule::never(),
        }
    }
}

/// Who is calling, as far as the transport could establish.
#[derive(Clone, Copy, Debug)]
pub struct Caller {
    /// The peer address is loopback.
    pub loopback: bool,
    /// A credential was presented and verified for this request.
    pub authenticated: bool,
    /// A credential is configured at all. When false, no request can ever be
    /// authenticated and every class requiring one is refused.
    pub token_configured: bool,
}

impl Caller {
    /// The caller a request with no credential and no configuration represents.
    /// Named so that the fail-closed default is something you ask for rather
    /// than something you get by forgetting a field.
    pub fn anonymous() -> Caller {
        Caller {
            loopback: false,
            authenticated: false,
            token_configured: false,
        }
    }
}

/// Why a method was not authorized.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PolicyRefusal {
    /// The class requires a credential and none is configured on the server.
    NoCredentialConfigured,
    /// The class requires a credential and this request did not carry one.
    Unauthenticated,
    /// The class is loopback-only and the peer is not loopback.
    RemoteNotAllowed,
    /// The class is refused in every configuration.
    Forbidden,
    /// The method is not in the table.
    UnknownMethod,
    /// The body is not a request or a batch of requests.
    MalformedBody,
    /// The batch has more elements than the policy allows.
    BatchTooLarge,
}

impl PolicyRefusal {
    /// The JSON-RPC error code.
    ///
    /// The -40 block is unused by `econ_rpc::errors`. A policy refusal must be
    /// distinguishable from a handler error: a client that cannot tell "you may
    /// not" from "that failed" will retry for ever.
    pub fn code(self) -> i64 {
        match self {
            PolicyRefusal::NoCredentialConfigured => -40,
            PolicyRefusal::Unauthenticated => -41,
            PolicyRefusal::RemoteNotAllowed => -42,
            PolicyRefusal::Forbidden => -43,
            PolicyRefusal::UnknownMethod => -44,
            PolicyRefusal::MalformedBody => -45,
            PolicyRefusal::BatchTooLarge => -46,
        }
    }

    /// The message sent to the caller.
    ///
    /// Deliberately uniform about *what* was refused: the text never says
    /// whether the method exists, so a caller cannot map the surface by reading
    /// refusals.
    pub fn message(self) -> &'static str {
        match self {
            PolicyRefusal::NoCredentialConfigured => {
                "this method requires authentication and no credential is configured on this node"
            }
            PolicyRefusal::Unauthenticated => "this method requires authentication",
            PolicyRefusal::RemoteNotAllowed => "this method may only be called from the local host",
            PolicyRefusal::Forbidden => "this method is not available over the network",
            PolicyRefusal::UnknownMethod => "this method is not available over the network",
            PolicyRefusal::MalformedBody => "not a JSON-RPC request or batch",
            PolicyRefusal::BatchTooLarge => "batch has too many elements",
        }
    }

    /// A short tag for a log line.
    pub fn tag(self) -> &'static str {
        match self {
            PolicyRefusal::NoCredentialConfigured => "no-credential-configured",
            PolicyRefusal::Unauthenticated => "unauthenticated",
            PolicyRefusal::RemoteNotAllowed => "remote-not-allowed",
            PolicyRefusal::Forbidden => "forbidden",
            PolicyRefusal::UnknownMethod => "unknown-method",
            PolicyRefusal::MalformedBody => "malformed-body",
            PolicyRefusal::BatchTooLarge => "batch-too-large",
        }
    }
}

/// Decide whether `caller` may invoke a method of `class`.
///
/// The checks run in order of how fundamental they are, so the reason a caller
/// is told is the most useful one: a forbidden class is forbidden whatever the
/// credential; a server with no credential configured is a misconfiguration
/// rather than a caller mistake; only then is the caller's own credential or
/// address at fault.
pub fn authorize(
    class: MethodClass,
    caller: &Caller,
    policy: &AccessPolicy,
) -> Result<(), PolicyRefusal> {
    let rule = policy.rule(class);
    if rule.always_refuse {
        return Err(if class == MethodClass::Unknown {
            PolicyRefusal::UnknownMethod
        } else {
            PolicyRefusal::Forbidden
        });
    }
    if rule.require_token {
        if !caller.token_configured {
            return Err(PolicyRefusal::NoCredentialConfigured);
        }
        if !caller.authenticated {
            return Err(PolicyRefusal::Unauthenticated);
        }
    }
    if rule.loopback_only && !caller.loopback {
        return Err(PolicyRefusal::RemoteNotAllowed);
    }
    Ok(())
}

/// Every method name in a body, without executing anything.
///
/// Accepts exactly what [`super::server::handle_body`]'s parser accepts — one
/// request object, or a non-empty array of them. A body this layer read
/// differently from the dispatcher would be authorized as one thing and
/// executed as another.
///
/// An element with no usable `method` member yields an empty name, which
/// [`classify`] reports as `Unknown`. This layer must not let a body past on
/// the grounds that it could not read it.
pub fn methods_in_body(body: &str, policy: &AccessPolicy) -> Result<Vec<String>, PolicyRefusal> {
    let value: Value = match serde_json::from_str(body) {
        Ok(v) => v,
        // Not JSON at all: the dispatcher's own PARSE_ERROR owns that answer,
        // and such a body reaches no method. Handing it on authorizes nothing,
        // because no method name is returned.
        Err(_) => return Ok(Vec::new()),
    };
    match value {
        Value::Object(ref o) => Ok(vec![method_name(o)]),
        Value::Array(items) => {
            if items.is_empty() {
                // An empty batch is the dispatcher's InvalidRequest.
                return Ok(Vec::new());
            }
            if items.len() > policy.max_batch {
                return Err(PolicyRefusal::BatchTooLarge);
            }
            Ok(items
                .iter()
                .map(|item| match item {
                    Value::Object(o) => method_name(o),
                    _ => String::new(),
                })
                .collect())
        }
        _ => Err(PolicyRefusal::MalformedBody),
    }
}

fn method_name(o: &serde_json::Map<String, Value>) -> String {
    match o.get("method") {
        Some(Value::String(s)) => s.clone(),
        _ => String::new(),
    }
}

/// Authorize a whole body: every element must be allowed, or none runs.
///
/// A batch is refused as a unit. Partial execution would mean a caller learning
/// which of its elements were allowed, and it would mean a wallet write
/// happening inside a request that was partly refused — a state no caller asked
/// for and none could undo.
pub fn authorize_body(
    body: &str,
    caller: &Caller,
    policy: &AccessPolicy,
) -> Result<(), PolicyRefusal> {
    let methods = methods_in_body(body, policy)?;
    for m in &methods {
        authorize(classify(m), caller, policy)?;
    }
    Ok(())
}

/// The JSON-RPC error body for a refusal, as a string ready to send.
///
/// `id` is `null`: the request was not executed, and this layer does not parse
/// far enough to be sure which id belongs to which element of a batch. A caller
/// that needs per-element ids is a caller whose batch was allowed.
pub fn refusal_response(refusal: PolicyRefusal) -> String {
    serde_json::json!({
        "jsonrpc": "2.0",
        "error": { "code": refusal.code(), "message": refusal.message() },
        "id": Value::Null,
    })
    .to_string()
}

#[cfg(test)]
#[path = "policy_tests.rs"]
mod policy_tests;

// A note on the refusal text, which diverges from the oracle's deliberately.
//
// `rust-oracle::rpc_policy` makes its messages explain which rule was broken,
// on the grounds that "a caller that reaches this layer has already satisfied
// the guard, so it is either the operator's own tool or a process the operator
// allowed onto the socket". That reasoning does not hold here: this tree has no
// HTTP-level guard in front of the dispatcher, so an arbitrary stranger reaches
// this layer directly. `UnknownMethod` and `Forbidden` therefore share one
// message, so refusals cannot be used to enumerate the method surface, and
// `a_refusal_does_not_say_whether_the_method_exists` holds that line.
//
// If a guard is added later, revisiting this is reasonable — but it should be a
// decision, not a drift.
