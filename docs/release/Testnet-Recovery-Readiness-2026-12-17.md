# Testnet recovery — readiness, storage and approvals

**Status: PREPARED, NOT EXECUTED.** Prepared 2026-12-17. **No recovery, mount,
clone, extraction, startup, seed publication, genesis regeneration, mining or
announcement is authorized by this document.**

This supplements [`mainnet-readiness/03-Testnet-Recovery-Plan.md`](mainnet-readiness/03-Testnet-Recovery-Plan.md),
which remains the execution plan. This document records what has changed since it
was written, names the protected backup storage the plan assumes and the project
does not have, and lists the approvals a recovery needs.

---

## 1. What is established, re-checked today

| claim | status |
|---|---|
| The network identity is on the surviving disk | **ESTABLISHED.** The 32 bytes at offset 1,340,350,464 of `{08f7f0fe-…}.vdi` base32-encode to **all 256 bits** of the published `g4nddfct…` address. Verified from **public key material only** — no secret byte was read, decoded, printed, exported or copied |
| The secret key is present | **LOCATED, NOT READ, NOT VERIFIED.** A 96-byte region consistent with `ed25519v1-secret: type0` sits at offset 1,340,346,368. Whether it is intact and usable is **the gap everything else is conditional on** |
| The chain data directory is on the same disk | **RECORDED, NOT RE-VERIFIED** today |
| The 2026-11-04 public-testnet genesis | **VERIFIED** — `005f52bbf8b19404486ab415fa43616e3b496f3f2f0d60f99cb3fccfce05a0ab`, timestamp `1793808250`, nonce `28`, against `src/econ_node/public_testnet.rs` and commit `1240b58` |
| The 2026-11-12 founder-mined block 1 | **VERIFIED** — 100 VLTR, no premine. Its **tip hash `00a316c1…` is from the project record and is not currently checkable** |
| Current chain height | **1**, unchanged since 2026-11-12, and **not verifiable from this host** — the onion service returns SOCKS5 `0x04` |

**Three events share the name `veltris-public-testnet-1`** and must never be
conflated: the 2026-10-14 pre-ceremony rehearsal (genesis `00d3be31aa87f2c3…`,
which was **never in `public_testnet.rs` in any commit**), the 2026-11-04
published genesis, and the 2026-11-12 block 1.

---

## 2. The disk, measured today

| | |
|---|---|
| VDI differencing chain | **5 files, 62.1 GB** |
| Snapshot directory in total | **72 GB** |
| The snapshot holding the identity | `{08f7f0fe-e532-4c46-ba37-569f61a0f94e}.vdi`, **12,960,399,360 bytes**, last written **2026-12-05 04:30** — the shutdown |
| Volume | `C:` — 931 GB, 897 GB used, **35 GB free, 97% full** |
| Second volume | **none.** Both paths the project uses are the same physical disk |
| External or removable storage attached | **none** |

**The shortfall is worse than when the plan was written.** The plan recorded 86.5
GB required against 61.2 GB free — a 25.3 GB gap. Free space is now **35 GB**, so
the same clone-based route is short by roughly **51 GB**. Free space on this
volume has also been observed to move by several GB between measurements, so it
should be re-measured immediately before any attempt rather than taken from here.


### 2.1 The volume got worse during this work, and there is an easy 28 GB

Re-measured 2026-12-18 after the test runs and the candidate build: **`C:` is at
99%, with 19 GB free** — down from 35 GB earlier the same day.

**`target/` alone is 28 GB.** `cargo clean` would recover it and close most of the
recovery shortfall on its own, at the cost of a full rebuild (hours, and the
pinned toolchain makes it deterministic). That is a trade, not an obvious win, so
it is listed as a decision rather than done.

What it does not change: **a recovery that writes the only copy of a network
identity back onto the only disk that holds it is still not a recovery.** Freeing
space on this volume makes the extraction possible; it does not make the backup
exist.

### 2.2 Two routes, and the cheaper one is not free either

* **Clone-and-merge** (what the plan describes): safest, needs ~86.5 GB of
  working space that does not exist, and so needs external storage first.
* **Read-only chain read**: present the differencing chain read-only and copy out
  only the hidden-service directory and the chain data directory. This is how the
  public key was already read — by raw offset, touching nothing. It needs a tool
  that opens a VDI chain read-only (`qemu-nbd -r` or equivalent), which is **not
  installed on this host**, and it still needs somewhere to put what it extracts.

Neither route removes the need for the backup destination in §3. **Recovering the
only copy of a network identity onto the only disk that holds it is not a
recovery.**

---

## 3. The protected external backup storage — identified, and absent

The plan's Phase 1 step 5 requires the identity to be backed up "offline,
encrypted, two media, custody recorded beside the release signing key". **None of
that exists.** What is required, concretely:

| # | requirement | why |
|---|---|---|
| 1 | **Two removable drives, ≥128 GB each**, not previously used for this project | One for the identity and chain backup, one for the second copy. ≥128 GB so the VDI chain fits if a full image is ever needed |
| 2 | **Stored in two different physical locations** | A second drive in the same drawer is one copy. The preservation plan already says this and it is still true |
| 3 | **Symmetric encryption at rest** — `gpg --symmetric --cipher-algo AES256`, passphrase held by the operator only | **The procedure is already verified** on this host: encrypt → delete → decrypt → **SHA-256 identical**, with a wrong passphrase failing closed. Tested twice, on both installed GnuPG builds |
| 4 | **Original digests recorded in plaintext** beside the encrypted blobs | So a restore can be proven, not assumed. The restore must be **performed**, not planned — the Git bundle was proven this way, by restoring from it and matching all 27 refs object-id for object-id |
| 5 | **Custody recorded** beside the release signing key (`83ACBAA8E2C3BE91`) | A key whose custody is undocumented is a key nobody is accountable for |

Until (1) and (2) exist, **the project has one copy of everything on one disk that
is 97% full** — including the Git history, the audit packages, and the only known
copy of the public testnet's identity.

---

## 4. Chain state must be verified before any restart

In this order, and the restart is conditional on all of it:

1. **Derive the onion address from the recovered public key** and compare to the
   published one. *Already done from the disk in place; to be repeated on the
   extracted copy.* Report match or mismatch, **never bytes**.
2. **Compare all three hidden-service files** against the `sha256sum` lines the
   provisioning record already contains. **This is the gate.** If the secret key
   does not verify, the published identity is gone and the fallback — a new
   identity and a corrected seed, drafted 2026-12-14 — is what happens instead.
3. **Start a node against the recovered data directory on an isolated network**
   and confirm, independently: the genesis hash, the height, the block-1
   coinbase, and **the tip hash that the disclosure deliberately leaves blank**.
4. **Confirm nothing else advanced.** The chain must be at height 1. A height
   above 1 would mean someone else mined and the public record is wrong in the
   other direction.
5. **Only then** is the disclosure's blank filled in, and only then is a restart a
   technical possibility rather than a hope.

**An isolated network means isolated.** The recovered node must not be able to
reach the internet, and must not be started with the recovered hidden-service
key in place — verifying a chain does not require publishing a service.

---

## 5. Operator approvals required

Recovery is not a technical decision at every step. These need the owner:

| # | decision | why it cannot be assumed |
|---|---|---|
| 1 | **Acquire the two drives** (§3) | Money and physical action; nothing else can proceed safely without it |
| 2 | **Authorize touching the VDI chain at all**, read-only, from a copy | The original is the only copy of the identity. The plan keeps it read-only at its 2026-12-05 timestamp; that property is only preserved if someone decides to preserve it |
| 3 | **Authorize reading the secret key for verification** | Step 4.2 compares a digest of the secret-key file. That is still the first time any process reads those bytes, and it should be a decision, not a side effect |
| 4 | **Install a read-only VDI reader**, if the §2.2 cheaper route is taken | New software on the host that holds everything |
| 5 | **Approve publishing the five prepared records** (§6) | They are about the owner, by the owner, and one of them is a disclosure of the owner's own conduct |
| 6 | **Decide whether a single-operator restart is announced at all** | Phase 2 of the plan asks this and it is unanswered. Restarting alone is honest if described as what it is; it is not honest if described as a network |
| 7 | **Name who runs the bootstrap, on what, and for how long** | The independence requirement was not met at launch and is not met now. **A second VM on this host does not satisfy it and will not be presented as if it did** |

---

## 6. The founder-mining disclosure and the public status correction

**Both are already drafted and are ready for approval.** They were prepared on
2026-12-15 and have never been published:

| file | what it is |
|---|---|
| `docs/public/prepared-2026-12-15/01-founder-mining-disclosure.md` | The 2026-11-12 block 1, mined by the founder, 100 VLTR to an address the founder controls — the only block the testnet has ever had |
| `docs/public/prepared-2026-12-15/02-issue-4-correction.md` | A comment correcting public issue #4, which still tells readers block 1 is available |
| `docs/public/prepared-2026-12-15/03-bootstrap-shutdown-record.md` | A dated record of the 2026-12-05 shutdown |
| `docs/public/prepared-2026-12-15/04-operational-status.md` | What the public testnet actually is right now |
| `docs/public/prepared-2026-12-15/05-recovery-and-schedule.md` | The proposed recovery and a schedule stated in dependencies, not dates |

**Publication order, as drafted:** 03 and 04 first (what happened, where we are),
then **01 and 02 together** — 01 is the disclosure and 02 points at it, and
publishing 02 alone would correct a claim and leave nothing in its place — then
05.

### 6.1 Two things to settle before they go out

* **One figure is deliberately blank.** The disclosure omits the block-1 tip hash
  (`00a316c1…` in the project record) because it cannot be verified today. §4.3
  fills it in. Publishing before then means publishing with the blank and saying
  why — which the draft already does — or waiting.
* **The repository's own status text is wrong in the same way the issue is.** The
  README badge reads *"public testnet: not launched yet"* and says it *"is being
  prepared"*, and `CONTRIBUTING.md` says *"no mainnet and no public testnet yet"*.
  The testnet launched on 2026-11-04, mined one block, and stopped on 2026-12-05.
  **These lines are in the tree that would be published as the public repository**
  (§1 of the preparation report), so correcting them is part of publishing, not a
  separate task.

---

## 7. What this document does not do

It does not recover anything, start anything, publish anything, or change the
network. It does not authorize reading a secret key — item 5.3 asks for that. It
does not schedule a restart: Phase 2 of the recovery plan has no answers yet, and
**a date proposed before those answers would be the same promise that 2026-12-05
broke.**
