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

- [x] encrypted backup written
- [x] backup **restored into a scratch directory and the identity compared**, not
      merely listed. A file of the right size is not a backup.
- [x] the backup is on a second physical medium

**Status: PASS, 2026-12-31, step 1 of the recovery session.** The ciphertext
hashes to the `sha256(cipher)` its own manifest records, and the decrypted
plaintext hashes to
`ce326e6d02913ac62b0f4e5d402d5b37fd189c01800bdcb959fca60d99c365d2`, equal to the
manifest's recorded `sha256(plain)`. The plaintext was piped straight into
`sha256sum` and never written to disk. Two physical copies — the host and the
external medium — re-verified byte-identical two months on.

**What it still does not establish, and this matters for G9.** That the identity
on the backup is the identity the historical bootstrap is *still running*. The
backup is from 2026-11-05 and the comparison against the live
`/var/lib/tor/veltris-bootstrap` has not been made, because that needs the VM
started, which the owner holds. If the live identity has drifted, the published
address is wrong — so this comparison belongs in the activation session, before
any address is published.

### G2 — The wallet is backed up and the backup restores

Separately from G1 and separately from G3. Verifying one has never been
verification of another.

- [x] encrypted wallet backup written
- [x] restored into a scratch directory and the address compared
- [x] on a second physical medium

**Status: PASS, 2026-12-31, steps 2–3 of the recovery session.** The backup
decrypts to 165 bytes hashing to
`3aa8b26b2d60571314ed48f030c21b0b603ab6fea6c163a74369f2b3f6c453f1`, and it is
the *right* wallet rather than merely a wallet: its address decodes to a version
byte plus 32 bytes, and those 32 bytes are the recipient commitment in the
height-1 coinbase output and in the single UTXO. The 100 VLTR this network has
ever issued is spendable by it. The owner entered the passphrase; it was never
collected, stored or printed, and the plaintext was piped straight into a
comparison rather than written out.

One gap closed in passing: the wallet backup had no recorded plaintext
fingerprint where the identity backup did, so a restore could be checked for size
and parsing but not matched against anything. That fingerprint is now recorded.

### G3 — The historical blockchain data is backed up and the backup restores

- [x] the chain directory archived
- [x] the archive opened, and the **genesis and tip hashes read back out of it**
      and compared with the table above

**Status: PASS, 2026-12-31, steps 4–6 of the recovery session.** Archive 20,480
bytes, sha256 `3d2f13ed…4747a98`, checksummed three times by two machines and
agreeing. `verify-chain` exited 0 against the archive's contents — bodies
VERIFIED, economics VERIFIED — reading back

| | from the archive | the table above |
| --- | --- | --- |
| genesis | `005f52bb…05a0ab` | matches |
| height | 1 | matches |
| tip | `00a316c1…66a8e5d0` | matches |
| issuance | 10,000,000,000 stardust = 100 VLTR | matches |

The archive carries the complete block bodies, the header chain, the persisted
UTXO state and the chain metadata, and **no** wallet, key, passphrase or Tor
identity — `wallet.vwlt` was in the source directory and is deliberately not in
the archive.

**The third backup location was not re-verified.** The in-VM copy, in the
service account's own `launchrep` directory, stands on its 2026-11-02 record,
rather than on evidence from
2026-12-31, because the VM was shut down before it could be hashed and the owner
directed that it not be restarted for that alone. A recorded gap, not an
oversight: two independent copies are verified and the wallet is proven correct
against the chain.

### G4 — Rollback readiness

Before the bootstrap is started at all, there is a documented, tested way back
to the exact state it is in now.

- [x] the pre-activation state captured — the chain archive of 2026-12-31,
      `sha256:3d2f13edd80850a4702345c0d4f381bbe0fa7184c0295a026339c24be4747a98`
- [x] **the restore path exercised, 2027-01-02, and it passed.** Not a hash
      check this time: the archive was copied (the original never opened for
      writing), extracted into an empty directory, and the accepted release
      build was pointed at the result. It read the restored data as a chain:

      network    veltris-public-testnet-1
      genesis    005f52bb…fce05a0ab
      height     1 tip 00a316c1…d66a8e5d0
      issuance   10000000000 stardust
      bodies     VERIFIED -- record CRC, header and body decode, Merkle root
                 bound to the header, key equal to the recomputed PoW hash
      economics  VERIFIED -- replaying the active branch from genesis
                 reproduces the persisted UTXO state, the recorded issuance
                 and the tip linkage

      Exit 0, on Windows, from the backup alone, with nothing written. The
      earlier verification established that the archive hashes to its manifest;
      this one establishes that the archive **is usable as a replacement**,
      which is the only property a rollback actually needs.

**Status: PASS for the data. See G4b — the configuration does not restore the
same way, and that is a separate finding.**

**The rollback procedure itself**, in order, once the VM is authorized:

1. Before anything starts: a VirtualBox snapshot of the bootstrap VM, taken
   powered off. That is the rollback for everything the archive does not cover.
2. The archive above, already on the external medium, already restore-tested.
3. To roll back: restore the snapshot. If the snapshot is unusable, create a
   fresh data directory and extract the archive into it — the step just
   exercised — then apply G4b's configuration note before starting a node on it.
4. Verify the rollback the way G4 was verified: `verify-chain` against the
   restored directory must print the recorded genesis, height 1 and that tip.
   A rollback that is not verified is a hope.

Nothing in steps 1–4 needs the owner except authorizing the VM to be touched.

### G4b — The historical configuration does not load in the accepted release build

Found 2027-01-02 while exercising G4, and it is the answer to "confirm
compatibility with the historical chain **and configuration**".

The restored `node.toml` is the bootstrap's own, and the accepted release build
**refuses it outright**:

    error: node.toml is not valid for this build:
    TOML parse error at line 60, column 2
       |
    60 | [tor.dial]
       |  ^^^
    unknown field `tor`, expected one of `network`, `data_dir`, `peers`,
    `relay_peers`, `seeds`, `services`, `mining`, `hardening`, `log_level`,
    `wallet`

So the two halves differ and must not be conflated:

| | restores into the accepted release build |
|---|---|
| the historical **chain** | **yes** — G4, verified twice over |
| the historical **node.toml** | **no** — rejected before the chain is opened |

`[tor.dial]` and `[tor.ingress]` exist only in a build compiled with
`--features experimental-ap1`. The accepted release build has no `tor` key at
all, so this is not a value being out of range; the table does not exist in its
schema.

**This is a decision, not a defect, and it is the owner's:**

- **Option A — run the bootstrap on the accepted release build**, with a
  restoration `node.toml` that carries the historical settings minus the two
  `[tor]` tables. The Tor admission ingress is then not in force. Note that the
  advertised onion was already recorded as unreachable (SOCKS5 reply `0x04`), so
  this removes a facility that was configured and not working.
- **Option B — run it on an `experimental-ap1` build**, which loads the file as
  written and keeps the ingress. That build is not the accepted release shape,
  and activating it would mean running the public bootstrap on a configuration
  no acceptance run covers.

**Recommendation: A**, with the historical file preserved verbatim beside the
restoration config rather than edited. The standing instruction is never to
delete the Tor sections, and nothing here deletes them: the test kept the
original as `node.toml.HISTORICAL-PRESERVED` and wrote the release-shaped file
beside it, which is exactly the shape the restoration should take.

What Option A does **not** do is give participants a reachable address. That is
G9 and M-23, and it is unchanged by this finding.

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

**Where the address goes is now decided and shipped empty.**
`deploy/public-testnet/node.community.toml` is the participant configuration for
this network — added 2027-01-02, because until then every profile `install-node`
selects by name was on `veltris-private-testnet-1` and a participant had nothing
to install. Its `peers` list is empty and its header says why at length: there is
no published authenticated bootstrap, `DEFAULT_SEEDS` is empty by design, and a
fabricated address would be worse than none. The Windows install check asserts
the health gate still reports "no peers and no seeds", so the first real address
cannot be added silently — it fails that control until somebody updates it
deliberately.

So G9 reduces to two owner acts: put the verified bootstrap address into that
file, and publish the key or keep the `UNSIGNED` notice. Nothing else about it is
outstanding.

---

## 2. Order of operations

The order matters and is not arbitrary: **every backup gate precedes every
step that touches the historical environment.**

1. G1, G2, G3, G4 — all four backups and the rollback path. **All four are now
   done**: G1, G2 and G3 separately verified 2026-12-31, and G4's restore path
   exercised 2027-01-02 against the accepted release build. What is left in this
   step is **only** the one comparison G1 could not make — whether the backed-up
   identity is still the one the live bootstrap runs — and that one needs the VM,
   so it belongs to the owner session rather than to the preparation.
   **G4b is new and must be read before step 3:** the historical `node.toml`
   does not load in the accepted release build, and which build runs the
   bootstrap is an owner decision with a recommendation.
2. Verify each restore *separately*. Three verifications, not one. **Done** —
   and the log says in terms that verification of one was never taken as
   verification of another.
3. Only then: configure the bootstrap from the restored data. Mining off (G6).
4. Start it. Verify G7 from the node's own surface — `/status` answering with the
   recorded network and genesis, not a port accepting a connection.
5. Put the bootstrap's verified address into
   `deploy/public-testnet/node.community.toml` and rebuild the participant
   bundles from that commit. The address ships *inside* the configuration a
   participant installs; an address that only exists in a web page is an address
   a participant has to type correctly.
6. Sign, or do not, and say which (G9). **The key already exists** — generated
   offline 2026-10-22, Ed25519, key id `83ACBAA8E2C3BE91`, with a paper backup
   whose restore test passed; see
   [Release-Authentication.md](Release-Authentication.md) §3, *The signing
   identity*. **There is no generation step and generating a replacement would
   orphan that backup.** What is outstanding is custody — moving the encrypted
   secret to owner-controlled removable media, separating the two paper sheets,
   and publishing the public key — and that is the whole of step 6.
   **No production key is generated here and no passphrase is ever requested in
   conversation.**
7. Publish the address and the checksums (G9).
8. Invite participants. G8 is satisfied by one of them, or it is not satisfied.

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
operators (M-22), sustained operation (now a maturity milestone), or participant
transaction signing (M-14). It would not make the software safe to hold value.
Those are tracked in the master acceptance register, which is held outside this
repository, and the amendment did not close any of them.

**M-20 is no longer on that list, and is not yet off it either.** The qualifying
fuzz run is complete — 613,336 CPU-seconds measured against a 604,800-second
CPU-week, 46 of 46 shards, 23 targets, 17,943,222,179 executions, zero crashes
and zero harness faults, verdict PASS
([M-20-Fuzz-Week-Evidence-2027-01-01.md](M-20-Fuzz-Week-Evidence-2027-01-01.md)).
Its one outstanding requirement is the word *published* in its acceptance
condition, and publication is the owner's authorization, not a technical step.
Activation would not change that either way.

Mainnet remains `mainnet_launchable: false`.
