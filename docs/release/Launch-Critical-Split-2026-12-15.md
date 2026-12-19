# What remains before mainnet, split by who can do it

The distinction that matters is not difficulty but **dependency**: work this
project can finish on its own machines, versus work that needs someone else, real
elapsed time, or money.

## A. Local technical work — no outside party required

| | item | state | blocker |
|---|---|---|---|
| A1 | **Live two-account IPC** | procedure written, not run | **elevation**. Two disposable accounts must be created; the procedure is in `Two-Account-IPC-Setup-2026-12-15.md` and awaits approval. Three of six criteria already closed. |
| A2 | **The harness binary for A1** | not written | nothing — ~60 lines. Deliberately deferred until the accounts it targets are approved. |
| A3 | **Five Unix-only verification targets** | not run | **~10 GB of disk and an idle host.** The VM is safe at 4096 MB (it has run there before; no `.sav` files, so the change is a config field). No code obstacle. |
| A4 | **Power-loss durability** | environment does not exist | ~11 GB: a sacrificial VM plus an 8 GB scratch disk, `hostiocache off`, `dm-log-writes`. Buildable here. |
| A5 | **Onion recovery** | 1 of 3 prerequisites met | **external storage, NTFS or exFAT.** The chain verifies from its own VDI headers; storage is 25.3 GB short; `D:` is Debian install media and FAT32. Route B needs ~20 GB, not 120. |
| A6 | **Observer transport** | both `tiny_http` defects still present | nothing but a decision. **This is the one that matters most of the remaining code work**, because unlike `econ_rpc` the observer *is* bound by a shipped node. |
| A7 | **M-19, M-29, M-15** | believed met | one idle host to re-verify on. |
| A8 | **`build-provenance` parameterization** | `harness/tests/build-provenance.test.mjs:292-293` hard-codes paths | unauthorized; small. |
| A9 | **`feature-matrix` suite** | FM002 fails | needs `.github/workflows/open6-windows.yml`, **which this repo does not have**. Either write it or retire the suite. |

**Everything in A is reachable from this desk.** A1 needs a privilege, A3–A5 need
storage, and the rest need only time.

## B. External dependencies — cannot be finished here at any effort

| | item | what it needs | earliest |
|---|---|---|---|
| B1 | **M-11 — independent external security audit** | a third-party firm engaged and paid, auditing consensus, storage, cryptography and networking | weeks to months after engagement. **Nothing starts until this is commissioned.** |
| B2 | **M-12 — all Critical/High findings closed** | B1's report to exist first | strictly after B1 |
| B3 | **M-30 — no privileged keys exist** | "verified by audit (M-11)" — the criterion names B1 explicitly | strictly after B1 |
| B4 | **M-22 — public testnet at scale** | **≥90 consecutive days with ≥10 independent operators.** The clock reads zero and cannot be compressed. | **90 days minimum**, after ten operators are recruited |
| B5 | **M-23 — production seed infrastructure** | ≥3 geographically distinct seeds on independent infrastructure | hosting contracts |
| B6 | **M-16 — coordinated disclosure live** | a published, monitored security contact plus one report processed end to end (a drill counts) | days, but needs a published address and a person |
| B7 | **M-25 — incident response rehearsed** | the procedure exercised with more than one participant | needs people |
| B8 | **C-6 / A-3a — ceremony custody** | two people present; signing-key custody assigned | an organizational decision |

## The critical path is B1 → B2/B3, and B4 in parallel

**B4 is the longest pole and the only one that is pure waiting**: ninety days
cannot be shortened by any amount of engineering, and the counter has not started
because the ten independent operators do not exist yet. Recruiting them is the
single highest-leverage thing that is not code.

**B1 is the widest blocker**: three criteria (M-11, M-12, M-30) are stacked behind
one engagement that has not been commissioned. Until it is, no amount of local
work moves them.

Everything in column A could be finished and mainnet would still be **at least
ninety days away**, and that is the number worth holding on to. The local work is
not what is holding the launch — which is a reason to do it carefully rather than
quickly.

## What this cycle moved

Nothing in column B. In column A: the `econ_rpc` transport and authorization are
done, the onion identity is **confirmed** rather than merely recoverable, and A1's
procedure and A5's prerequisites are now written down precisely enough to be acted
on by someone who is not me.
