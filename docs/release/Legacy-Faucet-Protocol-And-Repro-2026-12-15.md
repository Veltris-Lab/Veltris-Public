# The legacy faucet: its protocol, and the two weaknesses reproduced

Everything below is read from `src/faucet.rs` at commit `9d4bba5`, or measured in
a disposable project outside this repository.

## 1. The existing protocol, as the code answers it

### Routes (`handle_faucet_request`, `faucet.rs:602`)

| method + path | status | body |
|---|---|---|
| `GET /health` | 200 | JSON: `status`, `name`, `ticker`, `budget_remaining_vltr` |
| `GET /` | 200 | JSON (despite the helper being named `faucet_info_html`) |
| `GET /status` | 200 | `limiter.status_json(now)` — aggregate counters, no wallet data |
| `POST /request` **or `GET /request`** | 200 / 400 / 502 / limiter status | JSON `{ok, txid, address, amount_vltr}` or `{ok:false, error}` |
| anything else, **including every other method** | **404** | `{"ok":false,"error":"not found"}` |

Three details that constrain any replacement:

* **`GET /request` is supported**, and when the body is empty the address is taken
  from the **query string** (`let source = if body.trim().is_empty() { query } else { body }`).
  So a payout request legitimately arrives **with no body at all**.
* **Every unrecognized method currently returns 404, not 405**, because routing
  matches on the `(method, path)` pair and falls through to `_`.
* The response `Content-Type` is always `application/json`, set once in the loop.

### Rate limits and economics (`FaucetLimiter`, `faucet.rs:243`)

Per-address cooldown, per-IP cooldown, a daily budget, a per-request maximum, and
a rejection counter. `check(&address, ip, None, now)` decides; `record(...)` commits
**after a successful payout**; `note_rejection()` counts refusals.

**The payout invariant is `check` → `send_funds` → `record`, and today it is atomic
only because the server is single-threaded.** `send_funds` makes one `http_call`,
bounded at 10 s by explicit socket timeouts (`faucet.rs:103-109`) — the 90 s
`CONFIRM_TIMEOUT` belongs to the CLI's `wait_for_confirmation`, not the serve path.

### Intended bind behaviour

`--listen`, defaulting to `127.0.0.1:8790` (`faucet.rs:433`). An operator can bind
it anywhere, and **unlike the economic faucet there is no warning when they do.**

### The serving loop (`run_serve`, `faucet.rs:565`)

```rust
for mut request in server.incoming_requests() {
    ...
    let body = veltris::rpc::read_body_capped(request.as_reader());
    let (status, json) = handle_faucet_request(...);
```

**One thread. No workers. No hardening context, no rate limit, nothing at all
before the body is read** — the limiter lives inside `handle_faucet_request`, which
runs afterwards. So the body read is the first thing an unauthenticated client can
make this service do, and there is only one thread to make it do it on.

## 2. The two weaknesses, reproduced

Measured in `thttp-repro`, a throwaway cargo project outside this repository, built
against the same vendored `tiny_http` 0.12.0 and shaped like the loop above: one
serving thread, body read unconditionally.

### Weakness 2 first, because it is the severe one

A single connection declaring a large body and sending none:

```
baseline                                            "HTTP/1.1 200 OK"    in 3.1 ms
a good request with ONE oversized declaration parked "<NO RESPONSE AT ALL>" in 4.0 s  *** DENIED ***
a good request after recovery                       "HTTP/1.1 200 OK"    in 1.0 ms
```

**One connection, no authentication, no body sent, and the entire faucet stops
answering.** It recovers only when the attacker disconnects. This is the direct
consequence of the single serving thread plus an unconditional body read: the
thread parks inside `read_body_capped` waiting for bytes that never come.

### Weakness 1 did NOT reproduce as denial, and the measurement says what it is

One stalled `Content-Length: 1024` left the service fully responsive. That matched
the source reading: the eager `while offset != content_length` loop
(`request.rs:197-212`) runs on tiny_http's **`TaskPool`** during request
construction, and `task_pool.rs:67-77` spawns a new thread whenever none is free,
**with no upper bound**. So the cost is not denial, it is growth:

```
threads at rest:  9
stalled connections held:   8   process threads:   13
stalled connections held:  16   process threads:   21
stalled connections held:  32   process threads:   37
stalled connections held:  64   process threads:   69
a good request with 64 stalled connections held: "HTTP/1.1 200 OK" in 14.6 ms
threads after everyone disconnects: 70
```

**One thread per stalled connection, linear and unbounded — and the threads are
not reclaimed when the attackers disconnect.** Sixty-four connections cost
sixty-one permanent threads in a process that idles at nine.

### Why the distinction matters

They are different failure modes needing the same fix for different reasons. For
the legacy faucet the severe one is weakness 2, precisely **because** it is
single-threaded: what is a bounded per-worker cost in a multi-worker service is
total denial here. Reporting "stalled connections exhaust workers" would have
described neither accurately.

## 3. How the verified transport adapts

| requirement | mapping |
|---|---|
| methods | `["GET", "HEAD", "POST"]` — `GET` and `POST` are what `route` answers; **`HEAD` is included deliberately** so it keeps falling through to the existing 404 rather than becoming a transport-level 405 |
| `require_content_length` | **`false`** — `GET /request` legitimately carries no body and takes its address from the query string |
| `max_body` | `MAX_HTTP_BODY_BYTES`, the cap `read_body_capped` already enforced |
| rate limit before the body | the limiter is **inside** the handler, so the gate needs the limiter — see below |
| occupancy | **one worker, deliberately** — see below |

### Two decisions that are not mechanical

**The service stays single-threaded, and that is a correctness requirement, not
conservatism.** The payout invariant `check` → `send_funds` → `record` is atomic
today only because one thread runs it. Adding workers would mean either holding one
lock across `send_funds` — up to 10 s, which serializes everything and gains
nothing — or splitting the lock, which lets two requests both pass `check` before
either `record`s and **pays the same address twice**. The directive forbids changing
faucet economics; a second worker changes them. So occupancy is bounded at one, and
the fix for denial is the read deadline, which turns "forever" into "at most the
deadline".

**The rate-limit gate must consult the limiter, which lives in the handler.** The
transport's gate sees method, target and headers, which is enough to attribute a
peer; the limiter's per-IP cooldown can therefore be consulted before the body is
read, while the per-address check necessarily stays after it, because the address
is in the body. That split is honest: **an unknown client still gets one bounded
body read; a known-bad IP gets none.**

### One deliberate contract difference

Exotic verbs — `PUT`, `DELETE`, `TRACE` — currently receive **404**; after the
change they receive **405**. No existing test covers an unknown method (the one
route test covers an unknown *path*), nothing documented depends on it, and 405 is
the correct answer. It is recorded here rather than described as "no change".
