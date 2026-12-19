# M-14 control mapping: oracle module → production entry point → property → test

Decision 2 asks for this before any code moves. Every claim below was checked
against the current Git tree and the vendored crates, not taken from the oracle's
own description — and one of the three modules is not what its filename suggests.

The oracle read is `veltris-c14-cleanbuild-460de37f/extracted/rust-oracle`, the
only complete copy on this host (the CYCLE15 extraction is a directory skeleton
with no files). Digests: `rpc_guard.rs` `af8af923…` 21,423 B · `rpc_policy.rs`
`61a2c470…` 44,342 B · `bounded_http.rs` `8d680cfb…` 25,886 B.

---

## Control 1 — per-method authorization (`rpc_policy`)

**Production entry point.** `src/econ_rpc/methods.rs::handle` — the flat `match`
over method names, 36 arms. The decision has to sit *before* it: the dispatcher
has no parameter that could carry a caller, and the arms take the node directly.

**Security property.** A method is authorized by the class of thing it does,
before the body is dispatched and before any wallet lock is taken.

**The oracle's table matches this tree exactly.** Verified by set comparison,
not by reading:

* 36 methods in `METHOD_CLASSES`, 36 dispatcher arms.
* **Zero unclassified** — no client method would fall to `Unknown`.
* **Zero surplus** — no table entry names a method this tree lacks.

(My first extraction reported seven methods dispatched but absent from `METHODS`,
including `signrawtransaction`. That was my own regex failing on seven entries
rustfmt had wrapped across lines. The client is self-consistent; there is no such
defect. Recorded because the false positive is the kind that reads as a finding.)

**What would change, measured.** 18 of 36 methods become gated; 18 stay open:

| class | n | rule under the default policy |
|---|---|---|
| Chain | 9 | open |
| Network | 5 | open |
| Node | 4 | open |
| WalletRead | 6 | **token + loopback** |
| WalletWrite | 8 | **token + loopback** |
| Mining | 2 | **token**, any host |
| Admin (`stop`) | 1 | **token + loopback** |
| WalletSecret (`importprivkey`) | 1 | **refused in every configuration** |

**Two classifications worth defending, because they look wrong and are right.**
`validateaddress` and `decodeaddress` are classified `WalletRead`, which reads as
over-strict for what sound like pure codec functions. They are not pure: both
return `"ismine": n.wallet.owns(&a.pkh())` (`methods.rs:628` and `:647`). An
unauthenticated caller can therefore ask this node whether any address belongs to
the operator's wallet, and iterate. That is an operator-identification oracle, and
the classification is correct.

**Fail-closed.** `Caller.token_configured` is a distinct field from
`authenticated`. When no credential is configured, nothing can ever be
authenticated and every class requiring one is refused — the service is read-only
until an operator sets a token, rather than open until they do. `Unknown` falls to
`ClassRule::never()`, so a name nobody classified is refused *before* the lock,
not after, even though the dispatcher would also have refused it.

**Required tests.**
1. `sendtoaddress`, no token configured → refused; the node's wallet is untouched.
2. `sendtoaddress`, token configured but not presented → refused.
3. `sendtoaddress`, token presented, loopback → **dispatched** (the positive path;
   without it the test suite passes on a server that refuses everything).
4. `getblockcount`, nothing presented → dispatched (open classes stay open).
5. `importprivkey`, token presented, loopback → still refused.
6. `validateaddress` unauthenticated → refused, and the refusal is not a 404 that
   leaks whether the method exists.
7. A batch of 17 elements → refused on `max_batch`.
8. **Control:** every method in the dispatcher is classified, asserted as a set
   comparison, so adding an arm without classifying it fails the build's tests.
9. **Removal control:** deleting the authorization call makes tests 1, 2, 5 and 6
   fail. Asserted by construction — those tests assert refusal, which only the
   check produces.

---

## Control 2 — HTTP-level admission (`rpc_guard`)

**Production entry point.** `src/econ_rpc/server.rs:150-196`, the worker loop,
between `server.recv()` and `read_body_capped`.

**Security property.** Method, path, content type and declared length are checked
at the HTTP layer, so a malformed or oversized request is refused without the JSON
parser or the dispatcher being entered.

**What already exists here, so this is partly done.** The Phase-119 per-IP token
bucket is in place at `server.rs:170-181` and answers "how often". It does not
answer "whether", "what shape", or "how long" — and, as Control 3 shows, its
refusal path is itself the cheapest trigger for the allocation defect.

**Required tests.** Wrong verb, wrong path, wrong content type, absent
`Content-Length`, declared length over cap — each refused with the documented
status, and the dispatcher never entered (asserted by a counter, not by the
absence of an effect).

---

## Control 3 — `bounded_http` is NOT a read-deadline shim

Decision 2 says not to assume this module's purpose from its filename. It is not
"byte limits plus a timeout". Its own header is explicit: it is **a replacement
for the transport's request-reading path**, written because the two defects below
*cannot be fixed from outside `tiny_http`*, and because the offline registry holds
no vetted alternative — "no hyper, no axum, not even httparse".

It reads exactly one request shape (`POST`, mandatory `Content-Length` within cap,
JSON content type) and refuses everything else — no chunked encoding, no
keep-alive, no pipelining, no `Expect: 100-continue`, no upgrade, no compression,
no trailers — on the stated grounds that "every feature is a parser and every
parser is a place to be wrong".

### Defect 1 — an attacker-sized cleanup allocation. **Verified in the vendored crate.**

`tiny_http` 0.12.0, `src/util/equal_reader.rs`:

* line 70 — `let mut buf = vec![0; remaining_to_read];` inside `Drop`, where
  `remaining_to_read = self.size`.
* line 54 — `self.size -= len`, so `size` is the declared `Content-Length` minus
  whatever was actually read.
* `src/request.rs:191-215` — `content_length` is used **unbounded**. Bodies ≤ 1024
  are buffered eagerly; anything larger gets an `EqualReader` sized by the
  client's own number. Nothing caps it.

**The client is exposed on two paths, and the byte cap mitigates neither:**

| path | what happens | residual `size` at drop |
|---|---|---|
| **429 rate-limited** (`server.rs:176-181`) | responds and `continue`s **without reading the body** | the **entire** declared length |
| **over-cap body** (`http_util.rs:28`) | reads cap+1 bytes, discards, returns empty | declared − 16 MiB − 1 |

A request declaring 1.5 GB and sending no body therefore charges ~1,433 MiB in
both cases. **The Phase-119 hardening makes this cheaper, not dearer**: the
attacker does not have to send a body, and the rate limiter guarantees the
no-read path is taken. The byte cap is, exactly as the oracle says, on the wrong
side of the allocation.

**This cannot be fixed by adding a check.** Avoiding the allocation requires
`size` to reach 0, which means reading the whole declared body — the denial of
service itself. There is no ordering of checks inside the current transport that
avoids it, because the allocation precedes the read it is sized for.

### Defect 2 — no absolute read deadline. **Confirmed.**

`read_body_capped` is `reader.take(N+1).read_to_end(&mut buf)` — bounded in bytes,
unbounded in time. `recv_timeout` bounds waiting for the *next* request, not
reading one already accepted, and `tiny_http` exposes no per-connection timeout.
With a bounded worker pool, a handful of slow-drip clients is the service.

### Consequence for scope — stated plainly

Controls 1 and 2 are additive: they sit in front of existing code and change no
transport. **Control 3 is a transport replacement**, and no smaller change
delivers "rejection of slow, incomplete or malicious requests without exhausting
worker capacity". Three honest options:

1. **Adopt `bounded_http` as `econ_rpc`'s reader.** Delivers both properties.
   Largest change; needs its own review; the module is 25,886 bytes and refuses
   every HTTP feature the current transport accepts, so anything relying on
   keep-alive or chunked encoding breaks — nothing in this tree does, but that is
   a claim to test, not assume.
2. **Approve a vetted HTTP dependency** and rebuild the reader on it. The oracle
   says this is the right answer and that it needs a dependency approval, which is
   an operator decision and would change `Cargo.lock`.
3. **Record the allocation defect as accepted** and ship the deadline only — which
   closes Defect 2 and leaves Defect 1 open, with the 429 path as its trigger.

**Recommendation: (1), scoped to `econ_rpc` only**, leaving the explorer, faucet
and pool servers on `tiny_http` until each is reviewed. The economic RPC is the
one with wallet methods behind it and the one M-14 is about, it binds in no
shipped binary today, so a transport change there cannot regress a live service.

---

## What is NOT touched, in any option

Consensus, wallet cryptography, transaction economics, network separation, the
twelve L-16 frozen files, and the original oracle and its independent tests —
which stay exactly as they are, so the oracle continues to audit this tree from
outside rather than becoming part of it.

---

## Addendum, 2026-12-15: how §1's "exact match" was actually established

§1 reported the oracle's table and this tree's dispatcher as an exact 36/36 match
on the strength of a set comparison between two grep-derived lists. **That
comparison was not trustworthy, and saying so matters more than the fact that its
conclusion happened to hold.** Both sides were extracted by the same method, so a
systematic error in the extraction would cancel and read as agreement.

The control that settled it compares the table against `methods.rs` **read at
compile time with `include_str!`** — the file the program actually executes rather
than a second summary of it. It failed on its first run: the ported table said
`getconnectioncount`, where this tree dispatches `getnetworkinfo`. That was a
transcription error of mine, not the oracle's; the oracle's table has
`getnetworkinfo` and no `getconnectioncount`, so §1's conclusion about the oracle
stands — but it stood by luck, because the grep-derived comparison had reported
"zero unclassified, zero surplus" while my table was wrong.

The control also guards itself: it fails if the extraction finds fewer than 30
dispatcher arms, so it cannot pass vacuously if the parsing ever stops working.

**Compare against the artefact the program executes, never against a second
summary of it** — the same lesson as the manifest rule, arrived at from the other
direction.
