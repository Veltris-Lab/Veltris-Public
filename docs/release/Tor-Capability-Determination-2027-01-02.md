# Which build can actually carry participant connectivity over Tor

The question was whether the accepted release build supports the Tor bootstrap
architecture participants need, and to make the recommendation rather than hand
over two executables. **Answer: it does not, and the two builds are not
functionally equivalent.** Everything below was measured on 2027-01-02 against
the accepted release build, not read off a schema.

---

## 1. Which Tor functionality the accepted release build supports

**None, in the node itself.**

`src/econ_node/peer_transport.rs` gates the entire onion path behind
`experimental-ap1`, and without the feature the settings type is *uninhabited*:

```rust
#[cfg(not(feature = "experimental-ap1"))]
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum TorConfig {}
```

The file's own comment says what that means: `Option<&TorConfig>` "has exactly
one possible value — `None`. Nothing can construct one, no configuration can
produce one, and the Tor branches that are compiled out could not have been
reached even if they were not."

So this is not a disabled feature or a missing setting. **The code does not
exist in the accepted release build, and its absence is provable from the type.**

### Measured, peer by peer

A node was initialized with the accepted release build and given one peer entry
at a time:

| `peers` entry | result |
|---|---|
| `198.51.100.7` (bare IP) | **accepted** — `peers 1 for blocks, 1 for relay` |
| `198.51.100.7:29444` | **accepted** — `peers 1 for blocks, 0 for relay` |
| `bootstrap.veltris.example` | **refused**, exit 1 |
| `bootstrap.veltris.example:29444` | **refused**, exit 1 |
| `localhost:29444` | **refused**, exit 1 |
| `<56-char>.onion:29444` | **refused**, exit 1 — "which is not an address" |

Two things fall out of that table beyond the onion answer, and both matter for
the bootstrap address that gets published:

- **Names are never resolved.** The parse is `str::parse::<SocketAddr>()`, so
  only a literal IP works. A DNS bootstrap address is not an option.
- **A bare IP is dialled for blocks *and* relay; `IP:port` is dialled for blocks
  only.** A bootstrap published as `IP:port` leaves participants able to
  synchronize and **unable to send transactions**. Both refusal messages said
  "host" where only an IP works and mentioned none of this; both now say IP and
  name the dead ends (`ded05e1`).

## 2. Which functionality requires `experimental-ap1`

All of it:

| | what it is |
|---|---|
| `PeerTarget::Onion` | the only way a peer entry can become an onion target |
| `[tor.dial]` | the SOCKS5 proxy used to reach one |
| `[tor.ingress]` | the AP-1 admission proxy in front of the real listener |
| `tor.only` | the guarantee that no configuration can produce a clearnet socket |

Sizes, so the scale is not guessed at: ~115 KB across `src/anonymous_admission/`
(runtime, ingress, connector, transport, client, paging, wire, local), 16 gated
sites in `peer_transport.rs`, 20 in `econ_node/mod.rs`, 9 in `config.rs`.

## 3. Can the accepted release operate through an externally managed Tor service?

**Inbound: mechanically yes, with two caveats, one of which is fatal for this
purpose. Outbound: never.**

An external Tor daemon with `HiddenServicePort 29444 127.0.0.1:29444` forwards
to the node's ordinary TCP listener. The node is Tor-unaware and needs no Tor
support to *serve* that way. So the bootstrap side works.

**Caveat 1 — nobody running the accepted release can dial it.** The participant
packages are the accepted release build, and that build refuses a `.onion` peer
outright. An onion-only bootstrap is therefore unreachable by every package the
project distributes. This is the caveat that decides the question.

**Caveat 2 — the per-IP cap applies to the forwarder.** Behind an external
hidden service every participant arrives from `127.0.0.1`, and
`src/net_hardening/mod.rs` keys its cap on the peer IP with **no loopback
exemption**:

```rust
let held = state.per_ip.get(&ip).copied().unwrap_or(0);
if held >= self.limits.max_connections_per_ip {
```

The historical bootstrap's `node.toml` sets `max_connections_per_ip = 8`, so the
entire onion entrance would be capped at **8 concurrent connections**, and
`per_source_accept_burst = 16` / `per_source_accepts_per_sec = 8` would
rate-limit all Tor arrivals as though they were one abusive host. The control is
working as designed; it simply cannot tell a shared forwarder from a single peer.
Raising the cap weakens it for genuine clearnet peers too, because the setting is
global.

## 4. Can participants connect, synchronize and relay through the intended configuration?

**Only over clearnet, and only with a bare-IP bootstrap address.** Over Tor, with
the accepted release build, they cannot connect at all.

## 5. Do the historical genesis, chain, wallet and onion identity remain unchanged?

Yes, and nothing in this determination touches any of them.

| | state |
|---|---|
| genesis | `005f52bb…fce05a0ab`, unchanged; read back from the restored backup today |
| chain | height 1, tip `00a316c1…d66a8e5d0`, issuance 10,000,000,000 stardust; bodies and economics **VERIFIED** by replay from genesis |
| wallet | verified 2026-12-31; its address decodes to the commitment in the height-1 coinbase output |
| onion identity | untouched. Its backup's integrity was verified 2026-12-31; whether the backup is still the identity the live bootstrap runs needs the VM and remains the one open comparison |

---

## The determination

**`experimental-ap1` is genuinely necessary for Tor, and it is not ready to
deploy.** Its acceptance status, stated plainly:

| | |
|---|---|
| built by any workflow | **never.** Grepping every file in `.github/workflows/` on 2027-01-02 returned zero references to the feature |
| covered by any acceptance run | **no.** Every green run in the register was built with `default = []` |
| compiles today | **yes** — `cargo check --features experimental-ap1 --all-targets`, exit 0, 24 s |
| its own tests pass today | **yes** — 60 tests, **59 passed, 0 failed, 1 ignored**, 152 s, locally on Windows |
| exercised against a real Tor daemon | **no.** No test starts one, and no onion service exists in any fixture |

So the feature is not rotten — it is **unvalidated**. That is a different
problem with a much shorter path, and the path is free and unattended.

### Additional risks, named rather than implied

1. **Linux is where it would run and is where it has least evidence.** The
   bootstrap is Debian; every local result above is Windows.
2. **The ingress provides almost no spam resistance at the historical setting.**
   The preserved `node.toml` says so itself: at `difficulty = 4` the expected
   cost is ~16 SHA-256 attempts against a 65,536 budget — "a compatibility
   setting and provides negligible spam resistance".
3. **The per-IP cap of §3 is not solved by AP-1.** The ingress admits a
   connection and then connects to its own backend, so the backend still sees
   loopback.
4. **It would have to ship to participants**, not just to the bootstrap, because
   dialling an onion address is the participant's side of the connection. That
   makes it a distribution change, not a server change.

### The minimum remaining validation, in order

1. **Build and unit-test the feature on hosted CI, both platforms.** Done as of
   `a9500ac`: a `focused.yml` job `ap1-build` that compiles every target, builds
   the binaries, runs the 60 tests, refuses a zero-test pass, and carries a
   **negative control** — a default build must *still* refuse an onion peer, so a
   feature leak into the accepted release configuration fails the job. Dispatched
   as run `53246566694`.
2. **A fleet test over the ingress and connector paths**, on loopback, proving a
   transaction reaches a peer through them. This does not exist and is the
   largest of the four items.
3. **A real Tor daemon in CI**: an ephemeral hidden service, one node dialling
   another's onion address, blocks synchronized and a transaction relayed. `tor`
   is installable on a hosted Linux runner at no cost.
4. **A packaging run producing participant bundles with the feature**, and a
   focused acceptance over them, so the thing participants would install is the
   thing that was tested.

Until 1–4 are green the bootstrap must not run on it, and the bundles must not
ship it. **Nothing here deploys an unaccepted build as an accepted release.**

### What I recommend

**Do not choose between the two executables yet, because the choice as posed has
no good answer.** The accepted release build cannot carry Tor, and the build that
can has never been validated anywhere. Instead:

1. **Treat AP-1 validation as a public-connectivity blocker**, which it was not
   previously recorded as. It sits on the critical path to a reachable network
   and it is unattended work on free infrastructure.
2. **Keep the bootstrap's historical `node.toml` preserved verbatim** and prepare
   *both* restoration configurations — a release-shaped one and the original —
   so the activation session can use whichever the validation supports by then.
   Nothing is deleted either way.
3. **Do not open the clearnet alternative.** It works today with the accepted
   build, and a bootstrap on this connection would publish a residential IP,
   which was explicitly excluded. I am not recommending it, and I am naming it
   only so the omission is deliberate and visible.
4. **Hold the activation session's network step** until item 1 and item 3 of the
   validation list are green. Every other step of that session — rollback,
   identity comparison, executable installation, chain verification, signing
   custody, preservation records — is unaffected and can proceed.

The honest summary is that the restoration session can do everything except the
one thing it exists for, until the Tor path is validated. That is better found
now than in the session.
