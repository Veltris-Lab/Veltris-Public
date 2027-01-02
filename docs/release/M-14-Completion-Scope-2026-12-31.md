# M-14 — the bounded scope for participant spending

> The decision this scope is waiting on — what Model 1 means, whether to ship it
> before mainnet, terminal confirmation versus the stronger model, and what
> independent review has to establish — is
> [M-14-Decision-2027-01-02.md](M-14-Decision-2027-01-02.md).

**Status: SCOPE ONLY. Nothing here is implemented, merged or authorized by this
document.** `PARTICIPANT_SIGNING_ACCEPTED` stays `false`.

Written 2026-12-31 after reading what is already built, because the instruction
was to assess the existing implementation and the isolated branch **before**
proposing new development, and to reuse what is already tested.

Ordinary ownership transfer is essential functionality, not an enhancement. A
currency whose holders cannot transfer is not a currency. This document says
exactly what is missing, what is already done, and what evidence has to exist
before any of it is integrated.

---

## 1. What is already built and tested — most of it

**The spending path itself is complete.** `src/econ_node/send.rs` is ~8,800
lines and implements planning, fee selection, coinbase maturity, dust limits,
input limits, the on-disk journal, idempotency across restarts, double-spend
protection, and a classified refusal for every failure mode
(`WrongNetwork`, `InsufficientFunds`, `ImmatureFunds`, `FeeTooLow`, `Dust`,
`TooManyInputs`, `WalletLocked`, `MempoolRejected`). **The node knows how to
build and sign a transaction.** It refuses to, and the refusal is upstream of
all of this.

**The Windows trusted-account separation is built and green.**
`src/win_sign_ipc.rs` (56 KB) implements a named pipe that checks the caller's
Windows SID; `src/win_sign_ipc_tests.rs` (35 KB) covers it. All 30 tests passed
on hosted `windows-latest` in run `52297328183`, including an unauthorized
principal being refused, a nonce burnt even when authorization is declined, and
a malformed SID being an error rather than a silent "everyone".

**The inverted attribution rule is built, on its own branch.**
`signing/linux-attribution-2026-12-28` adds `src/econ_node/send_attribution.rs`
(505 lines) and `src/econ_node/send_tests.rs` (327 lines). It replaces *it is in
my directory, therefore it is mine* with: a request is authorized **only** when
attribution came from the authenticated boundary, the credentials are on the
allow-list, and the configuration permitting participant signing is in force.
`Authorized` is a type with a private field and no public constructor, so a
caller cannot claim authority — it can only be handed authority by the one
function that checks. `peer_credentials()` reads real `SO_PEERCRED` through
`libc::getsockopt` on a `UnixStream`, and treats a failed call *or a short
structure* as an error rather than as "unattributed".

**So the question is not "can this be built".** Three of the hard parts are
built and have tests. What is missing is smaller than what exists — and it is
load-bearing.

## 2. Why it still refuses today

[SIGNING-TRUST.md](../SIGNING-TRUST.md) is the shipped explanation. In short:
the only mechanism wired in is `same-account` — accept a request from a process
running as the same OS account — and on Windows such a process can open the node
with `PROCESS_ALL_ACCESS`, read its memory, and write into its queue. It is the
absence of authentication with a name that sounds like its presence. So the
public testnet, mainnet and any unrecognised network **refuse**, and writing
`signing = "same-account"` in `node.toml` on a participant network makes the
node **refuse to start** rather than quietly downgrade.

## 3. The bounded completion scope — six items, nothing else

| # | Work | Why it is necessary | Size |
| --- | --- | --- | --- |
| **1** | **A listener.** `peer_credentials` reads from a `UnixStream` that nothing in the node ever creates. Needs a Unix-domain socket, its own path permissions, and an accept loop that hands each connection to `authorize`. | Without it the attribution module is correct code that nothing calls. | the largest single item |
| **2** | **One `Attribution` for both platforms.** `win_sign_ipc` yields a verified SID; `Attribution::BoundaryVerified` speaks `uid`/`pid`. One adapter so Windows and Linux hand the *same* value to the *same* `authorize`, with the platform difference in the adapter and not in the decision. | Two authorization paths are two things to get wrong. | small, and the design decision matters more than the code |
| **3** | **The wiring.** `send` still consumes requests from the queue directory. Route it through `authorize`, and make the queue path **refuse** rather than fall back to the old inference. | This is the change that actually lifts the refusal, and the one that can silently reintroduce it. | moderate |
| **4** | **The journal-replay rule.** An already-signed journal entry must still replay after a restart while *new* signing stays disabled. Specified in the cycle 19 document; not on the shipping path. | Otherwise enabling signing and then disabling it strands coins mid-payment. | moderate, and it needs the design document first |
| **5** | **The two known `win_sign_ipc` limits.** The reply flush blocks until the authorized requester reads it — needs overlapped I/O with a deadline. And the kernel will not name a caller until it has spoken, so a bounded read precedes identification — the bound has to be enforced, not just documented. | Both are denial-of-service shapes on the signing boundary. | Windows I/O detail; self-contained |
| **6** | **One accepted configuration shape, and honest refusals.** Exactly one way to express the policy, and refusal text that does not tell the reader which line to write — a mistake an earlier build made. | A configuration silently reinterpreted is one the operator still believes is in force. | small |

**This is days of work, not an afternoon, and most of it is item 1 and item 3.**

### Explicitly out of scope

No change to consensus, maximum supply, emission, mining rewards, maturity,
transaction format, signature scheme, wallet file format or wallet ownership. No
new wallet, no GUI spending, no browser-exposed wallet API, no RPC spending
surface, no second signer. Nothing in items 1–6 touches the economic rules.

### A prerequisite that is not code

The three prerequisites for participant signing are specified in
`CYCLE-18-SIGNING-TRUST.md` and `CYCLE-19-SIGNING-TRUST.md`, which are **not in
this repository** — they are deliverables of the cycle 18 and 19 internal review
packages. SIGNING-TRUST.md says plainly that its summary is not enough for
anyone changing the boundary. **Those two documents must be read before item 1
starts**, because the prerequisites in them are the conditions this change has to
meet, and writing the code first and checking it against them afterwards is how
a boundary gets lifted on a technicality.

## 4. The acceptance evidence required before anything is integrated

Not after. Before.

1. The three prerequisites from the cycle 18/19 documents, each met and **cited
   by name** in the change.
2. Focused hosted controls **on both Windows and Linux**, each of which must
   refuse: an unauthorized principal; a request with no attribution at all; a
   replayed nonce; a request carrying a *claimed* identity; and an enabling
   configuration while `PARTICIPANT_SIGNING_ACCEPTED` is `false`.
3. A **negative control**: the same suite run against a scratch build with the
   gate flipped on must *fail differently*. A test suite that passes whether or
   not the boundary exists is testing nothing.
4. The existing 30 `win_sign_ipc` tests still green on hosted Windows, and the
   attribution tests green on hosted Linux. Reuse, not replacement.
5. On a **disposable test wallet** on a disposable network: an ordinary transfer
   that is admitted end to end, and the byte-identical request submitted from a
   *second account on the same machine* that is refused. Both, in one run, in
   one log.
6. The refusal text and `SIGNING-TRUST.md` updated in the same change, so the
   shipped explanation never describes a boundary that has moved.

## 5. What integration does not do

Merging items 1–6 with all of the above green **does not enable spending.**
`PARTICIPANT_SIGNING_ACCEPTED` is a source constant precisely so that switching
it on requires editing code a reviewer reads, and it stays `false` until the
owner authorizes flipping it as a separate decision from merging. M-14 is
satisfied when participants can spend *and* that has been accepted — not when
the code lands.
