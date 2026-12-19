# Running the faucet

**Phase 126, milestone 3.** `veltris-faucet` hands out coins on the Veltris
private testnet. This is what it is, how to run it, and the three things about
it that will bite an operator who skips ahead.

---

## 1. The faucet is a node

Not a small service that talks to a node — **a node**, with its own data
directory, chain, mempool, wallet, peers, and relay listener.

That is forced by the protocol rather than chosen. A transaction travels between
nodes: a peer that dials the faucet pulls what it holds, and — since Phase 127
C-1a — the faucet offers what it holds to the relay peers it dials itself, which
fetch it over that same connection. Either way the faucet has to hold the
transaction in a mempool, and a mempool that can accept a transaction needs a
chain-derived view of which coins exist.

Three consequences, in the order they will surprise you:

| | |
|---|---|
| **It carries a full chain.** | Tens of MB at testnet heights, and a synchronization on first start. Budget for it. |
| **It needs at least one relay peer.** | A peer it dials (it offers its payouts there) or one that dials it (that peer pulls them). With neither, the faucet will sign, record, and admit payouts that never leave the building. `check` warns; only traffic proves it. |
| **It holds a hot key.** | On a public network it is drainable by design. The limits bound the rate and the total; they do not prevent the eventual outcome. |

It is nevertheless **outside consensus**. It validates nothing and decides
nothing about the chain: it builds a transaction with the ordinary wallet API
and offers it to the ordinary mempool, which is the sole authority on whether it
is admissible. Nothing in it can mint. A bug here costs coins or availability —
never a fork.

---

## 2. Setting one up

```bash
veltris-node   init  --dir ./faucet          # it is a node; give it a node's directory
# edit ./faucet/node.toml: add at least one peer, keep relay_enabled = true
veltris-faucet init  --dir ./faucet          # writes faucet.toml
# put 64 hex characters of signing key in ./faucet/faucet.key
veltris-faucet check --dir ./faucet
veltris-faucet serve --dir ./faucet
```

### The key file

**The signing key is read from a file you supply, and from nowhere else.** There
is no compiled-in fallback, no environment variable, and no default. A missing or
malformed key file is a startup failure, not a warning.

```bash
# 32 bytes, hex, on one line
chmod 600 ./faucet/faucet.key      # or the Windows ACL equivalent
```

The published `veltris-private-testnet-1` faucet secret in the source is a **test
fixture**. It is spendable by anyone who reads the repository, and this binary
does not reference it. If you point a faucet at it, you are running a faucet
whose key is public — fine for a rehearsal, disqualifying for anything else.

---

## 3. The limits

Every one is in `faucet.toml`, and every one is enforced before a coin moves.

| field | what it bounds |
|---|---|
| `payout_stardust` | what one request pays |
| `per_request_max_stardust` | the ceiling any single payout may reach |
| `per_address_cooldown_secs` | how long one address waits between payouts |
| `per_ip_cooldown_secs` | how long one source waits |
| `window_secs` / `window_max_stardust` | a rolling budget that refills |
| `lifetime_max_stardust` | a budget that never refills. `0` means unbounded — a value you have to type |
| `audit_retention` | how many audit records are kept (§6) |

The defaults are deliberately tight: a day per address, an hour per source, and a
lifetime cap that is a fraction of the genesis allocation. Loosening them should
be a decision, not an accident.

**A configuration that could never pay is refused at load** — a window smaller
than one payout, a per-request ceiling below the payout, a zero payout. Better a
refusal at startup than a faucet that silently denies everyone.

---

## 4. Fail closed

The faucet refuses rather than guesses. It will not pay when:

- it is **not synchronized** — no successful sync round within `max_sync_age_secs`.
  A faucet paying from a stale view is guessing at its own balance;
- the **ledger cannot be written**. The ledger is the safety mechanism; if it
  cannot record a payout, the payout does not happen;
- a **budget or cooldown** is spent;
- the **address is not valid** for this network;
- the **wallet cannot build** the payment — usually out of spendable coins;
- the **mempool refuses** the transaction.

There is no path that grants on error, on overflow, or on a missing record.

---

## 5. Retries never pay twice

Every payout carries a **request id**, and the id is the primary key.

- Send a request with `"request_id"` and you own your own idempotency: asking
  again returns the *first answer* — same txid, no second payout — however many
  times you retry, and across a faucet restart.
- Omit it and the faucet derives one from the destination, the source, and the
  current cooldown bucket. An accidental double-submit inside one cooldown
  replays; a legitimate request after the cooldown lands in a new bucket.

A replay answers with the original disposition rather than a cooldown refusal,
because "did my request go through?" deserves the truth rather than a "no".

**The ledger is written before the transaction is submitted, never after.** A
crash in between leaves the request recorded as granted and the coins unspent:
one denied retry until reconciliation clears it, and nothing worse. The opposite
ordering turns the same crash into a second payout, and a retry loop into a
drain.

### Concurrency

**Payout decisions are serialized, and that is the mechanism — not an
optimisation.**

The faucet lives behind one mutex. A request takes it and holds it across the
*entire* sequence:

```
  lock ─► replay check ─► limits ─► reserve + record ─► fsync ─► submit ─► unlock
```

Nothing in that chain can interleave with another request, so:

- two requests carrying **the same request id** cannot both submit — whichever
  acquires the lock second finds the first one's record already in the ledger and
  is *replayed*, receiving the same txid;
- two requests for the **same address inside one cooldown** cannot both pass —
  the first writes the address's timestamp before releasing, so the second sees
  the cooldown;
- a **budget that fits two payouts cannot yield three**, because the check and
  the spend are one critical section rather than two.

All three are tested with real threads rather than argued from the shape of the
code: eight concurrent requests with one id yield exactly one grant and seven
replays; eight for one address yield one grant and seven refusals; and a window
sized for two payouts yields exactly two out of eight.

The lock is **released before the response is written**, so a slow client never
holds the next caller's decision hostage — the discipline Phase 123 established
for the chain lock, applied to this one. The read routes take the same lock only
long enough to copy a reading out.

If a worker panics mid-decision the mutex is poisoned, and every subsequent
request answers `503` rather than proceeding on state nobody vouches for. That is
the fail-closed direction.

---

## 6. The ledger, and what it survives

`faucet-ledger.json`, written temp → fsync → rename. It holds the cooldown
indices, the budgets, the pending payouts, the counters, and an **append-only
audit record** per decision:

```
request_id · timestamp · address · source · amount · txid · disposition · reason
```

Dispositions are `granted`, `completed`, `expired`, `denied`.

**Retention.** The audit log keeps the newest `audit_retention` records (10,000
by default) and drops the oldest. Budget accounting is *not* derived from it, so
retention never affects how much the faucet has paid — only how far back you can
look, and how old a retry may be and still replay. Retention must comfortably
exceed your longest cooldown; the loader refuses a value too small to make
replay reliable.

**A corrupt ledger is a startup failure, not a fresh start.** Starting empty
would reset every budget, which is exactly what someone able to corrupt the file
would want. Move it aside deliberately if that is genuinely what you mean.

### What happens to a payout that was admitted but never propagated

This is the case worth understanding, because it is the one that loses coins
quietly if nobody designed for it.

A transaction admitted to the local mempool but not yet pulled by any peer lives
only in this process. If the faucet stops there, it is gone from the network's
point of view — but it is **in the ledger**, so on the next start the faucet
reconciles every pending payout against its own chain and mempool, and does
exactly one of:

| finding | action |
|---|---|
| in the index — it reached a block | mark **completed** |
| in the mempool — still being offered | leave it pending |
| in neither, younger than `pending_expiry_secs` | **re-admit the same signed bytes** and count a rebroadcast |
| in neither, older than that | mark **expired** |

Re-admitting the identical transaction is safe: it either takes, is a duplicate,
or conflicts because it already confirmed. Reconciliation also runs periodically
while serving, so a payout that fails to propagate is retried rather than
forgotten.

`expired` is recorded loudly rather than hidden. The recipient never got their
coins **and their cooldown was still spent** — an operator may want to refund
them by hand. `veltris_faucet_expired_total` is the number to alert on.

---

## 7. Dry run

```toml
dry_run = true
```

Validates the request, checks every limit, builds and **signs** the transaction,
reports the txid it would have broadcast — and stops. Nothing is admitted,
nothing is relayed, and **nothing is recorded**: a rehearsal that consumed a
budget would make the rehearsal itself the thing to be careful about.

The response says `"submitted": false`, so a dry run can never be mistaken for a
payment.

---

## 8. The states

Reported at startup, on every state change, and on `/status`.

| state | meaning | pays? |
|---|---|---|
| **ready** | synchronized and serving | yes |
| **synchronizing** | catching up, or no recent successful sync round | no |
| **degraded** | running, but something is wrong — most often no peers, so nothing can pull its transactions | yes |
| **failed** | terminal: ledger corrupt, key missing, or the ledger became unwritable | no |
| **disabled** | an operator switched payouts off — see §8.2 | no |

`degraded` still pays because the operator may be mid-repair and the coins are
not at risk; it is loud about why. `synchronizing` refuses, because paying from a
view you cannot vouch for is the failure mode this exists to prevent.

### 8.1 Who the faucet thinks is asking

Every per-source control — the cooldown, the front-door rate limit, and the
audit trail — keys on **one** attributed address. By default that is the
address the connection came from, and no forwarded header is read at all.

Behind a reverse proxy that is the *proxy's* address for every client, which
means one user's payout starts a cooldown for everybody. Tell the faucet which
addresses may speak for a client:

<!-- label: illustrative -->
```toml
trusted_proxies = ["127.0.0.1"]
forwarded_header = "x-forwarded-for"
```

`trusted_proxies` names the address the proxy connects **from**, not the one it
listens on. On a single host that is normally `127.0.0.1`.

The header is read only from an address on that list, and the client address is
taken from the **right** of the list, skipping trusted hops. A client that sends
its own `X-Forwarded-For` therefore gains nothing: the proxy appends what it
actually saw, and that is the entry used. Anything unparseable, absent, or
entirely composed of trusted hops falls back to the connection address.

Setting `forwarded_header` without `trusted_proxies` is refused at startup
rather than quietly ignored. `check` prints which mode is in force.

### 8.2 Stopping payouts without stopping the faucet

Create `faucet.disabled` in the data directory:

```bash
touch /var/lib/veltris-faucet/faucet.disabled
```

Payouts are refused from the next request. `/status` and `/metrics` keep
answering, refusals are still written to the audit trail with the address that
asked, and `/health` returns 503 because the faucet genuinely will not pay.
Delete the file to resume — no restart, and no configuration change.

Reach for this, not for stopping the process: a stopped faucet takes its
`/status` and `/metrics` with it, exactly when you need them most. `dry_run` is
not a substitute either — it answers callers with a success-shaped `200` and
writes nothing to the ledger.

### 8.3 Reading the audit trail

```bash
veltris-faucet report --dir ./faucet --window 3600
```

Grants and refusals grouped by source and by address, busiest first, with
refusals by reason. Read-only, and it reads the ledger file rather than the
running node, so it works whether or not the faucet is up.

A single very busy source is the ordinary shape of a faucet behind a proxy, not
evidence of abuse. Check §8.1 before drawing conclusions from it.

### 8.4 How long records are kept

Thirty days by default, and at most `audit_retention` records:

<!-- label: illustrative -->
```toml
audit_max_age_secs = 2592000
audit_retention = 10000
```

An audit record names the address that asked and the address it came from, so
this is a privacy setting. `audit_max_age_secs = 0` removes the age bound
entirely and is a deliberate choice, not a default. Retention shorter than the
longest cooldown is refused: a record forgotten while its cooldown is still
being enforced would let a retry evade the cooldown that refused it.

Records past their age are dropped at startup and as requests are served, and
`serve` says how many went. **Upgrading to this build will drop records older
than 30 days on first start** — take a copy first if you want them.

---

## 9. Watching it

Read-only, same shape as the node's operator surface — no wallet, no balance, no
key material, no control, no shutdown.

```bash
curl -s http://127.0.0.1:28450/health     # 200 while paying, 503 otherwise
curl -s http://127.0.0.1:28450/status
curl -s http://127.0.0.1:28450/metrics
```

| metric | why you care |
|---|---|
| `veltris_faucet_up` | 1 while it will pay |
| `veltris_faucet_requests_total` / `approvals_total` | demand, and how much of it is served |
| `veltris_faucet_denials_total{reason=…}` | which control is doing the work — a cliff in one reason is usually abuse |
| `veltris_faucet_pending` | payouts awaiting confirmation. Should return to zero |
| `veltris_faucet_completed_total` | **the only proof a peer is really pulling from you** |
| `veltris_faucet_expired_total` | payouts that never arrived. Alert on any increase |
| `veltris_faucet_rebroadcasts_total` | retries after a restart or a failed propagation |
| `veltris_faucet_recovery_total{kind=…}` | what startup reconciliation did |
| `veltris_faucet_window_remaining_stardust` / `lifetime_remaining_stardust` | how much is left to give |

Bind it to loopback and put a reverse proxy in front if the public is to reach
it; the proxy is where TLS belongs. `check` warns when the front door is bound
anywhere but loopback. **If you do that, set `trusted_proxies` — see §8.1 —
or every client will share one cooldown.**

The faucet has its own per-client rate limit, separate from the node's
`[hardening]`, which has never governed this door:

<!-- label: illustrative -->
```toml
[front_door]
request_burst = 240
requests_per_sec = 60
```

It applies to the read routes as well as `/request`, so a monitoring scrape
shares the budget with anything else attributed to the same address.

---

## 10. Requesting coins

```bash
curl -s -X POST http://127.0.0.1:28450/request \
  -d '{"address":"tvltr1…","request_id":"my-unique-id"}'
```

| status | meaning |
|---|---|
| `200 granted` | paid; `txid` included |
| `200 replayed` | this request id was already decided; the original answer |
| `200 dry-run` | signed but not submitted |
| `400` | the address or the body is not usable |
| `429` | a cooldown or budget refused it; `retry_after_secs` when waiting helps |
| `503` | the faucet is not in a state to pay; `state` says which |

---

## 11. Related

- [Public-Testnet-Architecture.md](Public-Testnet-Architecture.md) — where the faucet sits, and the key-custody model
- [Node-Operator-Guide.md](Node-Operator-Guide.md) — the node underneath it
- [Public-Testnet-Guide.md](Public-Testnet-Guide.md) — why the current faucet key is a test fixture
