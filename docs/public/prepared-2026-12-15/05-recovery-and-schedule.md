# Proposed recovery and revised validation schedule

**Prepared 2026-12-15. Published 2026-12-19 with the initial public commit. Nothing in it has been started, and the
restart itself needs a separate decision.**

## What makes a recovery possible

The bootstrap machine's disk survives, and it holds both things a restart needs:

* **the network identity** — Tor's hidden-service key material is physically
  present on one VirtualBox snapshot, confirmed by the presence of the
  `ed25519v1-secret: type0` file header, and attributable to the Veltris
  bootstrap by its own provisioning record and by the two mapped ports;
* **the chain** — the `veltris-public-testnet-1` data directory and the genesis
  block are on the same disk.

So the testnet can come back **at its published address, on its existing
history**. The alternative that was drafted on 2026-12-14 — a new identity and a
corrected seed — is kept as a fallback and is not needed unless step 3 below
fails.

## Phase 1 — recover, and back up what was never backed up

Nothing here touches the original disk; everything works from a copy.

1. **Clone the snapshot** to a separate working file. The original stays
   read-only at its 2026-12-05 timestamp.
2. **Extract, offline:** the hidden-service directory and the provisioning
   record, and the chain data directory.
3. **Verify without disclosing.** Derive the onion address from the recovered
   public key and compare it to the published one; compare all three
   hidden-service files against the `sha256sum` lines the provisioning record
   already contains. Report match or mismatch, never bytes. **This is the step
   everything else is conditional on.**
4. **Verify the chain** independently: start a node against the recovered data
   directory on an isolated network and confirm the genesis hash, the height, and
   the block-1 coinbase — including the tip hash that `01` deliberately leaves
   blank.
5. **Back the identity up.** Offline, encrypted, two media, custody recorded
   beside the release signing key. Amend the provisioning script, which refuses
   to copy the key and is the reason there was nothing to restore from.

Phase 1 can be done on this hardware, by one person, and needs no external
participation. It is the only phase that is true of all three.

## Phase 2 — decide what a restart commits to

A restart is not a technical step. The 2026-12-05 outage happened because the
public testnet was one virtual machine on one desktop with no notice procedure,
and nothing in Phase 1 changes that. Before the network is announced as running
again, three things need answers that do not currently exist:

* **Who runs the bootstrap, on what, and for how long?** The existing
  requirement — provider and physical independence, outside founder-controlled
  hardware and outside the founder's LAN — was not met at launch and is not met
  now. A second VM on this host does not satisfy it and will not be presented
  as if it did.
* **What is said when it stops?** The absence of this is the whole of the
  2026-12-05 record.
* **Is a single-operator testnet worth announcing at all**, or should the restart
  wait until at least one independent operator is willing? Restarting alone is
  honest if it is described as what it is; it is not honest if it is described as
  a network.

## Phase 3 — the revised validation schedule

The original window closes 2026-12-24. It will not be met, and saying so now is
better than letting the date pass. There is no point proposing a new date before
Phase 2 has an answer, so the schedule below is stated in dependencies rather
than in dates:

| | depends on | can be done here |
|---|---|---|
| Identity and chain recovered and backed up | nothing | **yes** |
| Correction and disclosure published | the above, for the tip hash | **yes** |
| Linux-only verification complete | host memory headroom | **yes** |
| Power-loss durability demonstrated | sacrificial storage, a kernel module | **mostly** |
| Authenticated signing IPC accepted | two Windows accounts, independent review | **no** |
| Public testnet running again | Phase 2 | **no** |
| 90 days of operation with 10 operators | the above, and nine other people | **no** |
| Mainnet ceremony | all of it, plus a second person present | **no** |

The last three are not engineering problems and cannot be closed by working
harder on this computer. The 90-day, 10-operator requirement is unchanged; it has
not been amended and will not be amended quietly to fit a schedule.

## What participants are asked to do

Nothing, for now. Stop any node you have pointed at the public testnet — it
cannot synchronize and is not misconfigured. A restart will be announced here
before it happens, with the address and the height it resumes from, and with who
is operating it.
