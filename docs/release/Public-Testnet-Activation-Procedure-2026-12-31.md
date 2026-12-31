# Restoring the existing public testnet — the activation procedure

**Status: PREPARED, NOT AUTHORIZED.** Nothing in this document may be executed
until the project owner authorizes restoration. It is written so that when that
authorization comes, the work is a checklist and not a design exercise.

**No new network is created here.** `veltris-public-testnet-1` already exists.
It produced its first block, no independent miner ever joined it, and its
intended operating period was never completed. This procedure brings *that*
network back, with its genesis, its magic and its history intact. Creating a
second public testnet is not authorized and would destroy the only real
operating record the project has.

The recorded identity, which must match at every step below:

| | |
| --- | --- |
| network | `veltris-public-testnet-1` |
| magic | `0x564C5443` |
| genesis | `005f52bbf8b19404486ab415fa43616e3b496f3f2f0d60f99cb3fccfce05a0ab` |
| height at freeze | 1 |
| tip at freeze | `00a316c1f3fb42fbef3b8514dbcf2eda35450648721418597c5843bd66a8e5d0` |
| issuance | 100 VLTR |
| genesis allocation | **none** |

---

## 0. What this procedure does NOT decide

It does not decide whether to restore. It does not authorize mainnet, signing,
publication or founder mining. It does not mark any acceptance criterion
satisfied. The governance amendment of 2026-12-31 moved three *network
maturity* requirements to later milestones; it changed no security requirement
and it did not make the network ready. See
[Launch-Governance-Amendment-2026-12-31.md](Launch-Governance-Amendment-2026-12-31.md).

---

## 1. Pre-activation gates

Every gate is **pass or stop**, except G8, which was amended on 2026-12-31 into a recording obligation and no longer blocks activation. A gate that cannot be evaluated is a stop, not a
pass — "not verified" has never been a synonym for "fine". The status column is
as of 2026-12-31 and must be re-evaluated at the time of activation, because
several of these can regress.

### G1 — The bootstrap identity is backed up, encrypted, and the backup restores

The onion identity and node key are the one asset for which no second copy
exists anywhere. If this is lost the advertised address changes and every
published bootstrap reference becomes wrong.

- [ ] encrypted backup written
- [ ] backup **restored into a scratch directory and the identity compared**, not
      merely listed. A file of the right size is not a backup.
- [ ] the backup is on a second physical medium

**Status: NOT DONE.** Requires the owner. It is step 1–2 of the recovery
session, deliberately ahead of everything else.

### G2 — The wallet is backed up and the backup restores

Separately from G1 and separately from G3. Verifying one has never been
verification of another.

- [ ] encrypted wallet backup written
- [ ] restored into a scratch directory and the address compared
- [ ] on a second physical medium

**Status: NOT DONE.** Requires the owner (passphrase). The passphrase is never
collected, stored or printed.

### G3 — The historical blockchain data is backed up and the backup restores

- [ ] the chain directory archived
- [ ] the archive opened, and the **genesis and tip hashes read back out of it**
      and compared with the table above

**Status: NOT DONE.** Does not require the owner for the archive step; does
require the second medium.

### G4 — Rollback readiness

Before the bootstrap is started at all, there is a documented, tested way back
to the exact state it is in now.

- [ ] the pre-activation state captured
- [ ] the restore path exercised once

**Status: NOT DONE.**

### G5 — The release carries the right genesis, and this is read from the binary

Not from a config file, not from a document. The shipped build must print the
recorded genesis itself.

- [x] **PASS, verified 2026-12-31.** A node started from the Windows
      participant bundle logged
      `chain height 0 tip 005f52bb…fce05a0ab` — the recorded genesis exactly —
      and its `/status` surface reported the same value over HTTP.

### G6 — Mining is disabled on the bootstrap node

The bootstrap exists to serve headers and relay transactions. Founder mining is
not authorized, and a bootstrap that mines is a bootstrap that earns.

- [ ] `node.toml` on the bootstrap has mining off
- [ ] confirmed from the running node's own status, not from the file

**Status: READY TO SET; not set, because the bootstrap is not configured yet.**
The control exists: `veltris status` reports `mining on`/`off` from the node.

### G7 — The bootstrap answers as a Veltris node, not merely as an open port

A listening socket proves nothing. This was recorded as an actual error earlier
in the project: a held port was reported as a running node.

- [ ] the node's own `/status` answers
- [ ] it reports the recorded network and genesis
- [ ] `veltris doctor` on a second machine reaches it

**Status: NOT DONE.** The capability is verified — the read-only surface works,
answers HTTP/1.1, and `init --observe` now switches it on for participants —
but no bootstrap is running.

### G8 — Independent synchronization — RECORDED WHEN IT HAPPENS, NOT A GATE

**Amended 2026-12-31 on the owner's instruction: this is no longer a
pre-activation gate.** Its original form required an independent participant to
exist *before* the network could be made available, which is circular —
nobody can join a network that is withheld until somebody joins it. The
instruction was to make an appropriately limited and safe experimental network
available for participation without waiting for one, to record genuine
independent connectivity when a real participant joins, and not to claim that it
has already occurred.

So this is a **recording obligation**, and the things to record are:

- [ ] a machine that is not the owner's reached the bootstrap — with the date, and nothing identifying whose machine it is
- [ ] whether it synchronized to the recorded tip
- [ ] whether it reported the same genesis

**Status: HAS NOT HAPPENED.** No independent participant has ever connected to
this network, and its intended operating period was never completed. That is
what the public material says and it stays that way until the three lines above
can be filled in from an actual event.

What changed is that activation no longer waits on it. What did not change is
that it cannot be claimed before it occurs, and that a second virtual machine on
this computer will never be the thing that fills it in.

### G9 — The published bootstrap address is authenticated

A participant must be able to tell that the address they were given is the real
one, and the release must not ship an address that is wrong.

- [ ] the address is published in a place the owner controls
- [ ] the download it accompanies is checksum-verified
- [ ] the bundle's `UNSIGNED` notice is still accurate, or signing has happened

**Status: NOT DONE.** Release signing (M-26) is prepared and open; no production
key exists, and generating one is not authorized. Until then the bundle ships
`SHA256SUMS.txt.UNSIGNED` and says so.

---

## 2. Order of operations

The order matters and is not arbitrary: **every backup gate precedes every
step that touches the historical environment.**

1. G1, G2, G3, G4 — all four backups and the rollback path. Owner present.
2. Verify each restore *separately*. Three verifications, not one.
3. Only then: configure the bootstrap from the restored data. Mining off (G6).
4. Start it. Verify G7 from the node's own surface.
5. Publish the address and the checksums (G9).
6. Invite participants. G8 is satisfied by one of them, or it is not satisfied.

Steps 1 and 2 do not start the historical bootstrap VM. Nothing in this
procedure starts `Veltris-Debian13`, and `Veltris-Node-B` stays in its saved
state, until the owner authorizes it with the backups already verified.

---

## 3. What a participant is told, honestly

Taken from the shipped bundle, which already says all of this:

- You cannot send transactions. The node refuses to sign on the public testnet
  and that refusal is deliberate. You can mine, receive, read balances and
  follow the chain.
- GPU mining is not available.
- There is no seed phrase and no recovery. Back up the wallet file.
- Test coins have no value and are not promised any.
- **There is one bootstrap, and the owner runs it.** If it is down, the network
  is down. That is a real limitation of a founder-operated start and it is not
  hidden.
- **Do not mine before you have a peer.** A node with nobody to talk to mines a
  private chain — measured at eight blocks in forty seconds — which is
  discarded the moment it connects to the network.

---

## 4. What activation would and would not establish

It would establish that the software runs as a network: that blocks and headers
move between machines that are not the same machine, and that a participant can
join without compiling anything.

It would **not** establish independent security review (M-11), independent
operators (M-22), sustained operation (now a maturity milestone), fuzz coverage
(M-20), or participant transaction signing (M-14). It would not make the
software safe to hold value. Those are tracked in the
master acceptance register, which is held outside this repository, and the
amendment did not close any of them.

Mainnet remains `mainnet_launchable: false`.
