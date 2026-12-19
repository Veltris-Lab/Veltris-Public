# Record: the public-testnet bootstrap shutdown, 2026-12-05

**Prepared 2026-12-15. Published 2026-12-19 with the initial public commit; the text below is unchanged from the day it was written.**

This record exists because the shutdown was not recorded anywhere at the time.
The network stopped serving and no document in the project said so — which is why
public issue #4 still invites people to connect to it.

## What happened

| | |
|---|---|
| Network | `veltris-public-testnet-1` |
| Launched | 2026-11-04 16:00 UTC |
| Only block mined | height 1, 2026-11-12 16:01:29 UTC |
| Bootstrap stopped | **approximately 2026-12-05 01:30 UTC** |
| Served since | nothing |
| Announced at the time | **nothing** |

The bootstrap was a single Debian virtual machine on the founder's own hardware,
running `veltris-node` behind a Tor v3 hidden service that mapped exactly two
ports, 29444 (p2p) and 29445 (block relay), both to loopback. The VM was shut
down and the hidden service went with it. The published onion address has
returned SOCKS5 error `0x04` — host unreachable — ever since.

The VM's disk carries a last-written timestamp of **2026-12-05 04:30:18 +0300**,
which is 01:30 UTC, and that is the basis for the time above. It is the machine's
own record rather than a note anybody made.

## Why it stopped

The honest answer is that it was stopped as part of other work on the same host
and nobody treated it as a public service that needed an announcement. There was
no incident, no compromise, no data loss and no attack. There was also no
maintenance window, no notice and no status page, because none of those existed.

## What was lost, and what was not

* **Not lost: the chain.** Height 1 and the genesis block are on the VM's disk,
  which has not been deleted or reused.
* **Not lost: the network identity.** This record initially would have said the
  hidden-service key was gone — a search of the host filesystem found no copy of
  it, and the provisioning script deliberately never made one. That conclusion
  was wrong. The key lives inside the *guest's* filesystem, and the guest's disk
  is intact. Recovery is covered in the schedule published alongside this.
* **Lost: a month.** The testnet was down for ten days before anyone wrote this
  sentence, and the validation period it was supposed to provide did not happen.

## What is being changed so this does not recur

1. A status document that is updated when the network's state changes, published
   alongside this record.
2. The hidden-service identity backed up, offline, under the same custody as the
   release signing key. Its absence is the reason this record nearly had to
   announce a new address.
3. No restart of the public testnet without a stated operating commitment —
   who runs it, on what, and what happens when it stops. A bootstrap on one
   person's desktop with no notice procedure is what produced this record, and
   restarting the same arrangement would produce it again.
