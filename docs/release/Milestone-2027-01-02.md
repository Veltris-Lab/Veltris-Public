# Milestone — 2027-01-02

The ten elements that were asked for, in order, and nothing else.

---

## 1. Exact candidate commit

**`982261c`** on `correction/sd644-own-cost-2026-12-31`, pushed.

Eight commits were added today, from `b63f143`:

| commit | what |
|---|---|
| `30d24d9` | the transaction-relay intermittent — mechanism established and the race removed |
| `e3a5533` | a focused hosted job for it, on both platforms |
| `d856e0d` | the signing key has existed since October and the document said it had not |
| `e4d7d6a` | the M-14 decision document |
| `41d03a2` | G4's rollback tested; the historical `node.toml` does not load in the release build |
| `c4d6459` | all 31 criteria re-cut into A/B/C/D with recommendations |
| `ca381b7` | the participant packages preserved — which found two verification defects |
| `982261c` | what of those two is demonstrated and what is only fixed in source |

`main` is at **`8c63803`**, which carries the M-20 fuzz publication.

## 2. What was completed

1. **M-20 published** to the public repository and moved OPEN → PASS. The
   register recalculates to **PASS 10 · FAIL 3 · NOT VERIFIED 4 · OPEN 9 ·
   BLOCKED 5 = 31**.
2. **The relay intermittent diagnosed to its mechanism** and the mechanism
   removed: a single refused connect at startup armed a 60-second peer cooldown
   whose length equalled the harness's entire 60-second measurement window, and
   the condition was invisible in three places at once. No deadline, threshold or
   assertion was changed.
3. **The signing identity established as available and usable.** It exists, it is
   recoverable, and the document that said otherwise is corrected.
4. **The M-14 decision document**, with a recommendation.
5. **G4 rollback tested**, and a restoration blocker found while testing it.
6. **All 31 criteria sorted** into safety blockers, my work, your decisions and
   external maturity, with five staged-launch amendments — four recommended, one
   refused.
7. **The participant packages preserved**, which corrected a digest I had wrong
   and found two defects in the download-verification path.

## 3. What was actually verified, as opposed to changed

| claim | how |
|---|---|
| M-20's evidence is published and reachable | three documents read back from the API on `main`; the preserved receipt is 1,105 bytes there, so its LF pinning held |
| the relay mechanism holds on the platform that failed | hosted run `53237467573`, **6 of 6 green**, ubuntu and windows, three attempts each; the new `relay` column read `3` for the relaying node and `0` for the cut-off one |
| the signing medium is intact | its SHA-256 re-hashed 2027-01-02, byte-for-byte the value recorded at creation in October |
| the historical chain restores into the accepted release build | extracted from the backup into an empty directory; genesis, height 1, tip and issuance all as recorded; bodies and economics **VERIFIED**; exit 0 |
| the historical `node.toml` does **not** load in that build | `[tor.dial]` rejected as an unknown field, before the chain is opened |
| both bundles are internally complete | 51/51 and 58/58 files against their own manifests, zero mismatches; all four executables in each |
| the Windows manifest CR defect is fixed | bundle rebuilt: 5,737 bytes, **zero** carriage returns, `sha256sum -c` exit 0 on every line |

**Not verified, and not claimed:** the manifest-coverage fix has been checked
with `bash -n` and `js-yaml` and **has not been executed**. A packaging run is
what demonstrates it.

## 4. Which requirements remain outstanding

Twenty-one of thirty-one. Three failing (M-04, M-05, M-21), four unverified
(M-09, M-12, M-18, M-30), nine open (M-03, M-16, M-17, M-19, M-24, M-25, M-26,
M-27, M-31), five blocked (M-08, M-10, M-11, M-22, M-23). Each is placed, with a
reason, in
[Mainnet-Reconciliation-ABCD-2027-01-02.md](Mainnet-Reconciliation-ABCD-2027-01-02.md).

## 5. Which of those genuinely prevent public connectivity

**One.** The public testnet has no published authenticated bootstrap address:
`peers = []`, the seed files carry reserved documentation addresses,
`DEFAULT_SEEDS` is empty by design (M-23).

Everything else a participant needs exists — packages for both platforms,
checksums, installation, wallet, mining and troubleshooting instructions, and an
honest limitations list. **One consolidated session produces that address**, and
it is the only thing standing between today and a reachable network.

A second item is adjacent but does not block connectivity: the bootstrap's own
configuration needs one decision (G4b) before it starts.

## 6. Which genuinely prevent mainnet

Ranked by what would actually hurt, not by count:

1. **M-11** — nobody independent has audited this code. Everything else is
   recoverable; this is the one I will not propose staging.
2. **M-04 and M-05** — no activation mechanism and no version negotiation, so
   there is no safe way to ship a consensus fix after launch.
3. **M-14's function** — participants cannot transfer. The criterion passes
   because it is written about the boundary; a currency whose holders cannot
   transfer is still not a currency.
4. **M-08** — no mainnet genesis, and no third party to reproduce it.
5. **M-18 and M-27** — chain recovery unproven at scale and on a clean machine.

## 7. What I can complete without you

M-09, M-12, M-15, M-17 (same-host, labelled), M-19's build and suite, M-21's CI
guard, M-24's configuration and drills, M-27 on a hosted clean machine, M-31's
drafting, the M-14 engineering items 1, 2, 3, 5 and 6, the Windows pipe-DACL
measurement against a second account that this machine cannot host, and the
relay finding's integrated regression.

M-18 is on that list with a caveat: a 100,000-block chain has to be produced
before migration and rollback can be measured at that scale, and I have not yet
established how long that takes. I will not call it small until I have.

## 8. Estimated remaining unattended work

**Two to three weeks of working time**, plus 72 hours of elapsed time for the
soak that needs almost no attention, plus M-18's unknown.

Roughly: M-21 and the pipe-DACL measurement are hours each; M-15, M-27 and the
relay regression are about a day each; M-09, M-24 and M-31 are a day or two each;
M-12 is two; the M-14 engineering is the largest single block at several days,
most of it the Unix listener and the wiring.

## 9. Estimated remaining owner-attended work

**About four hours of hands-on time, in two sessions**, plus reading.

- **The consolidated activation session** — one to two hours. Every preparatory
  item that does not need you is done; G4's rollback is tested; the scripts are
  written.
- **The signing-custody session** — one to two hours. Moving the encrypted secret
  to removable media, separating the two paper sheets, publishing the public key.
  No key is generated and no passphrase is ever typed into a chat.
- **Ten decisions**, consolidated into one list with a recommendation each. Two
  of those recommendations are *not yet*.

That is the whole of what I need from you for everything in sections 7 and 8 to
proceed.

## 10. The exact next action required

**Authorize the consolidated activation session, and pick one option for G4b.**

It is the only action that unblocks public connectivity, and it unblocks every
clock in the external-maturity group at the same time — M-03's thirty days and
M-22's ninety cannot begin until the network is reachable.

If you would rather do one thing than two, the G4b choice can be made in the
session itself; my recommendation is the accepted release build with a
restoration configuration beside the preserved original.

Nothing in sections 7 and 8 waits on this. I will continue with it regardless.
