# Public testnet: operational status

**Prepared 2026-12-15. Published 2026-12-19 with the initial public commit; the text below is unchanged from the day it was written.** Accurate as of 2026-12-15.

## Short version

**The public testnet is not running.** It launched on 2026-11-04, mined one
block on 2026-11-12, and stopped serving on 2026-12-05. There is nothing to
connect to today.

## Detail

| | |
|---|---|
| Network | `veltris-public-testnet-1` |
| Genesis configured | **yes** — pre-committed and verified by commit-reveal |
| Genesis hash | `005f52bbf8b19404486ab415fa43616e3b496f3f2f0d60f99cb3fccfce05a0ab` |
| Historically launched | **yes**, 2026-11-04 16:00 UTC |
| Currently operational | **no**, since approximately 2026-12-05 01:30 UTC |
| Current height | **1**, and unchanged since 2026-11-12 |
| Blocks mined by anyone other than the founder | **none** |
| Seed nodes reachable | **none** |
| Published onion address | returns SOCKS5 `0x04`, host unreachable |

## If you are running a node against the published seed

It will not synchronize, and that is not your configuration. A node pointed at
the public testnet today will start, sit at the genesis block, and report its
configured peer without ever connecting to it. There is nothing wrong with the
software and nothing to debug. You may leave it stopped until a restart is
announced.

The shipped client compiles **no seed address at all** — `DEFAULT_SEEDS` is an
empty list — so whatever address you configured came from the announcement, not
from the binary. That is deliberate: the client cannot phone home to anything it
was not explicitly told about.

## What is and is not affected

* **Mainnet: unaffected, and also not running.** The mainnet genesis is unset and
  the binary refuses to start that network at all. It is gated behind a ceremony
  that has not happened. Nothing about the testnet changes that either way.
* **The private testnet: unaffected.** It is a local network, it needs no
  bootstrap, and it works today. Everything in the client's own test suite that
  exercises mining, payments, relay and recovery runs on it.
* **Your testnet coins: unaffected and worthless, as designed.** There are none
  beyond the single founder-held coinbase, which is disclosed separately. No
  testnet balance carries to the mainnet ledger.

## What happens next

A recovery and a revised validation schedule are published alongside this. The
summary: the network identity and the chain are both recoverable from the
bootstrap machine's disk, so a restart can keep the published address and the
existing history rather than starting over. The restart itself is not yet
scheduled, because restarting it on the same single-desktop arrangement that
produced the 2026-12-05 outage would be a promise this project cannot keep.

This document will be updated when any line in the table above changes.
