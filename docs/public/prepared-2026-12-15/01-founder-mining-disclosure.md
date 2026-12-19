# Disclosure: the first block of the public testnet was mined by the founder

**Prepared 2026-12-15. Published 2026-12-19 with the initial public commit; the text below is unchanged from the day it was written.**

On **2026-11-12 at 16:01:29 UTC** the Veltris public testnet
(`veltris-public-testnet-1`) reached height 1. That block was mined by me, the
project's founder, on my own hardware. Its coinbase paid the block subsidy —
**100 VLTR** — to an address I control.

It is the only block the public testnet has ever had. The chain has been at
height 1 since that day.

## Why this is being said now, and not then

It should have been said then. The public announcement invited people to mine,
and from 2026-11-12 onward one of the things being offered had already been
taken. Nobody was deprived of anything they could not still get — every block
from height 2 up remains unmined — but the record was allowed to stay wrong, and
public issue #4 still tells readers today that the first block is there for
whoever finds it. It is not. The correction is published alongside this.

The delay was not a decision to conceal. The block was mined during bootstrap
validation, the disclosure was drafted, and it sat unpublished while the project
worked on other things. That is a worse reason than a deliberate one would have
been, because it means nobody was watching the thing that mattered.

## Exactly what was mined

| | |
|---|---|
| Network | `veltris-public-testnet-1` |
| Network magic / chain id | `0x564C5443` |
| Genesis hash | `005f52bbf8b19404486ab415fa43616e3b496f3f2f0d60f99cb3fccfce05a0ab` |
| Genesis timestamp / nonce | `1793808250` / `28` |
| Height mined | **1** |
| Block timestamp | `1794499289` = 2026-11-12T16:01:29Z |
| Coinbase subsidy | **100 VLTR** (10,000,000,000 stardust; 8 decimals) |
| Paid to | an address under `pvltr1qq5gzsts…`, held by the founder |
| Premine | **none.** The genesis block allocates nothing. Every coin in existence was mined, including this one. |

These are testnet coins. They have no price, no market and no path to the
mainnet ledger: the mainnet genesis is a separate, unset, ceremony-gated chain
and no testnet balance carries into it. The disclosure is not about value. It is
about the record being accurate.

> **One figure is from the project record rather than from something checkable
> today.** The block's tip hash was recorded as beginning `00a316c1…`, but the
> node that held the chain was shut down on 2026-12-05 and the chain has not been
> readable since. Rather than restate a hash that cannot currently be verified,
> it is left out of the table above. It will be stated — or corrected — when the
> chain is recovered, which is step 3 of `05-recovery-and-schedule.md`. The
> height, the date, the subsidy and the genesis are all independently
> re-derivable from the source and are not in doubt.

## What is being done about it

1. This disclosure, published.
2. Public issue #4 corrected so it stops saying block 1 is available.
3. The founder-held coinbase is **not** being spent, moved or used while the
   testnet is being re-established, and any later use will be announced before
   it happens rather than after.
4. For the mainnet, the governance requirement already on the books stands
   unchanged: no founder mining before the public start, and the ceremony's
   two-person requirement applies. Nothing in this disclosure amends it.

## What this does not excuse

A testnet whose first block went quietly to the person who announced it is a
small failure of the kind that is only small because somebody wrote it down
afterwards. The remedy that matters is not this document; it is that the next
such event is disclosed on the day.
