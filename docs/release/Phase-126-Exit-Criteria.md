# Phase 126 exit criteria

**Phase 126, milestone 7.** What had to be true for this phase to be finished,
what has to be true before the network is public, and what has to be true before
anyone works on mainnet.

This is a gate document, so it is written to be **evaluated, not admired**. Every
criterion names the instrument that measures it and the command that produces
the reading. §5 records what those commands actually returned at commit
`5a84487`, on the machine this phase was built on.

---

## 0. How to read this

Three classes, and the difference between them is the whole point:

| class | meaning | if it fails |
|---|---|---|
| **Gate (G-n)** | **Mandatory.** Phase 126 is not complete while any gate is unmet | the phase is not done |
| **Advisory (A-n)** | Recorded because somebody will want the number. Never blocks | note it and continue |
| **Prerequisite (P-n, N-n)** | Conditions for a *later* decision -- public testnet, or mainnet work | that decision is not available yet |

A criterion that cannot be measured on the available hardware is marked
**NOT EVALUABLE HERE**, and says why. It is never quietly marked passed: the
distinction between "checked and true" and "could not check" is the one this
whole phase has tried to keep visible.

**No criterion asserts a performance threshold.** The ops tooling has recorded
rather than judged since Phase 122, and inventing a latency bound here that
nothing measured would be a number with no evidence behind it.

---

## 1. Mandatory gates

### G-1 -- Consensus is untouched

**Statement.** No frozen component changed at any point in the phase:
`header.rs`, `block_validation.rs`, `asert.rs`, `chain_work.rs`,
`compact_target.rs`, `u256.rs`, `pow_compare.rs`, `genesis.rs`, `veltrishash.rs`.

**Instrument.** `git diff` across the whole phase, not per commit -- a file
changed in M2 and reverted in M5 would pass a per-commit check and still be a
consensus change.

<!-- label: command -->
```bash
git diff --stat 3293e7f..HEAD -- src/header.rs src/block_validation.rs \
  src/asert.rs src/chain_work.rs src/compact_target.rs src/u256.rs \
  src/pow_compare.rs src/genesis.rs src/veltrishash.rs
```

**Passes when** the output is empty.

### G-2 -- The test suite is green, and any exception is named

**Statement.** Every target passes in debug. In release, the only permitted
failures are in the legacy `stress` binary, which is a recorded maintenance item
predating this phase.

**Instrument.** `cargo test --all-targets --no-fail-fast`, debug and release.

**Passes when** debug has zero failures, and the set of failing release targets
is a subset of `{stress}`.

This gate is deliberately written as a **subset test rather than a count.** A
count would let a new failure hide behind a familiar one.

### G-3 -- The node serves no administrative RPC

**Statement.** The method table containing `sendtoaddress`, `importprivkey`, and
`stop` is not reachable from any shipped binary. Not disabled -- absent.

**Instrument.**

<!-- label: command -->
```bash
grep -rln "econ_rpc" src/*.rs
```

**Passes when** the only hit is `src/lib.rs`, which declares the module. Any
binary appearing here means a node could serve a wallet and a kill switch with
no authentication.

### G-4 -- The operator surface is off by default, loopback when on, read-only

**Statement.** `observe_enabled` defaults to `false`; `observe_bind` defaults to
loopback; the surface reaches the chain and mempool and nothing else.

**Instrument.** The generated `node.toml` template, and `veltris-node check`,
which warns when the surface is bound anywhere but loopback.

**Passes when** a freshly initialized directory has the surface off, and enabling
it does not expose the wallet.

### G-5 -- Deployment procedures execute, and repeat safely

**Statement.** Install, service, firewall, verify, upgrade, and rollback run to
completion, and running any of them twice leaves one service, one task, one
firewall rule, and no stale artifacts.

**Instrument.** `scripts/validate-deployment.ps1` -- 24 scenarios, executed
against the real scripts rather than inspected.

**Passes when** every scenario passes.

**Scope.** Windows only. Linux artifacts are provided and unvalidated -- A-1.

### G-6 -- The fleet harness runs, and reports honestly

**Statement.** `veltris-ops multihost` executes all nine scenarios, and its
honesty rules hold: a measurement not taken is `null` rather than `0`, a scenario
that could not run is `skipped` with a reason, and `unreachable` and `unhealthy`
are separate conditions in every output format.

**Instrument.** `veltris-ops multihost --inventory fleet.toml --start-local`,
plus the module's own tests.

**Passes when** the run reports 9 of 9, and the resource columns are empty for
any host the harness did not start.

### G-7 -- The documentation agrees with the binaries

**Statement.** Every documented command, flag, configuration key, quoted message
and link is checked against the implementation, and the CLI reference is
generated from `--help` rather than written.

**Instrument.** `scripts/verify-docs.ps1`.

**Passes when** it exits 0.

### G-8 -- The build is reproducible and the bundle is shippable

**Statement.** The release script produces binaries with recorded checksums from
a pinned toolchain, and the bundle has no dead links on the operator path.

**Instrument.** `scripts/build-release.ps1`, then `scripts/package-testnet.ps1`.

**Passes when** both complete and the link check reports no fatal links.

**What "reproducible" claims here** is narrow and stated in
[Reproducible-Builds.md](Reproducible-Builds.md): same commit, same pinned
toolchain, same output. It is not a claim about a different machine or a
different operating system.

### G-9 -- Operational validation passes

**Statement.** A local cluster starts, mines, synchronizes, relays, restarts,
reconnects, reorganizes, verifies, and shuts down cleanly; and every injected
fault recovers.

**Instrument.** `veltris-ops cluster --nodes all` and `veltris-ops faults`.

**Passes when** the cluster pass reports every check passing at 2, 3 and 5
nodes, and failure injection reports every fault recovered.

### G-10 -- Network identity is consistent everywhere

**Statement.** One network, one genesis, reported identically by
`veltris-node version`, `genesis`, `status`, the operator surface, and the
metrics endpoint.

**Instrument.** `veltris-node genesis` and `version`; the `identity` scenario of
the harness compares them across a fleet and treats two genesis hashes as a hard
failure.

**Passes when** every surface reports
`veltris-private-testnet-1` and genesis `00613eb9...`.

### G-11 -- No key material is committed or shipped

**Statement.** No wallet, key file, or secret is tracked in the repository or
included in the release bundle.

**Instrument.**

<!-- label: command -->
```bash
git ls-files | grep -iE "wallet.*\.(json|vwlt)$|\.key$|secret"
```

**Passes when** the output is empty, and the bundle contains no `.vwlt`.

**Note the exception this does not cover.** The *testnet faucet* key is derived
from a constant in the source and is therefore public by construction. That is
deliberate for a private testnet and is a blocker for a public one -- P-1.

---

## 2. Advisory checks

Recorded, never blocking. Each exists because somebody will eventually ask.

| id | check | why it is advisory |
|---|---|---|
| **A-1** | Linux deployment artifacts | provided, never executed here. No Linux or WSL on this machine; marking it a gate would mean marking it passed on no evidence |
| **A-2** | Legacy `stress` flake rate | a maintenance item predating the phase, measured across the M4/M5 boundary and found indistinguishable. It affects a test binary, not the node |
| **A-3** | `%TEMP%` fixture collision | a test-harness defect: recycled process ids can reuse a fixture directory name. Tracked separately |
| **A-4** | `cargo fmt` drift | pre-existing in files this phase did not create; the files it did create are formatted |
| **A-5** | Resource figures | 10 MB working set, 14 threads, ~1 KB per block of storage. Measurements, not budgets |
| **A-6** | Block intervals | meaningless on this network: difficulty is deliberately trivial, so timings are noise rather than trend |

---

## 3. Before a public testnet

**None of these is met.** They are the distance between what this phase built and
a network strangers can be invited to.

| id | requirement | why it blocks | measurable by |
|---|---|---|---|
| **P-1** | **A new genesis with a faucet key that is not in the source** | the current key is derived from a published constant; anyone can drain the faucet at will, and the allocation is visible to all | genesis ceremony record; the key file exists and its material is not in any commit |
| **P-2** | **At least three seed hosts at stable addresses, operated by more than one person** | a single operator's seeds are a single point of both failure and trust. A node with one peer trusts that peer for its whole view of the chain | the published seed list; `peer-topology` reporting no host with fewer than two peers |
| **P-3** | **Multi-host validation actually executed** | the harness exists and has never crossed a network. Latency, packet loss, NAT, clock skew and firewalls appear only when there is a network in between | a `multihost` report with `all_loopback: false` |
| **P-4** | **Peer discovery, or a written and accepted manual-bootstrap policy** | today a node whose configured peers are all down has no way to find the network | implementation, or a policy document naming who publishes addresses and how |
| **P-5** | **Linux validated** | most operators will not be on Windows, and the Linux artifacts have never been run | `verify-deployment.sh` executed on a real Linux host |
| **P-6** | **A soak of this stack** | the Phase 58 soak covered the legacy stack. This one has been exercised for minutes, not days | `veltris-ops soak` over 24h with its invariants green |
| **P-7** | **Faucet abuse controls beyond cooldowns** | cooldowns and a budget bound the rate, not a determined drainer | a documented policy, and whatever mechanism implements it |
| **P-8** | **Monitoring and alerting deployed, not just documented** | §4 of the infrastructure document is a procedure nobody is running | a scrape target with alerts on divergence and on the monitor itself |
| **P-9** | **Published, verifiable artifacts** | checksums exist for local builds; nothing has been published for anyone to verify against | a release with checksums, reproduced independently at least once |
| **P-10** | **A security contact and a disclosure path** | inviting strangers without one means the first finder has nowhere to send it | `SECURITY.md` with a monitored contact |

**The gate that contains all of them:** a public network needs a **new genesis**,
and a genesis change is a new network. P-1 through P-10 should be satisfied
*before* that genesis is generated, not after, because afterwards each fix costs
another network.

---

## 4. Before any mainnet work

Listed to keep the boundary explicit. **Nothing in Phase 126 advances any of
these**, and no part of this phase should be read as progress toward mainnet.

| id | requirement |
|---|---|
| **N-1** | An independent security audit by someone who did not write the code |
| **N-2** | Consensus specification ratified, with the recorded errata resolved -- the independent verifier found two (encode non-termination below 2^16, and overflow substitution wording) that must be fixed before a production implementation |
| **N-3** | A genesis ceremony that is publicly verifiable and demonstrably has no premine |
| **N-4** | The proof-of-work decision settled and frozen across networks. This network mines **VeltrisHash** (262,144-byte scratchpad, 4,096 iterations); other networks in this repository have historically used SHA-256, and shipping a chain whose PoW differs by network is a decision that has to be made deliberately, not inherited |
| **N-5** | Long-run soak, reorg behaviour, and adversarial testing at a scale this hardware cannot produce |
| **N-6** | A key-management story for people who are not operators. Wallets are unencrypted files today |
| **N-7** | Economic parameters final and reviewed -- supply, subsidy schedule, fees |
| **N-8** | Whatever legal and regulatory review applies. Explicitly outside engineering, named so it is not forgotten |

---

## 5. Evaluation at `5a84487`

Every reading below came from running the named instrument on the machine this
phase was built on: Windows 11, Rust 1.97.0, `veltris-private-testnet-1`.

### 5.1 Gates

| gate | reading | verdict |
|---|---|---|
| G-1 consensus untouched | `git diff 3293e7f..HEAD` over the nine frozen files: **empty**. 50 files changed in the phase, none of them protected | **PASS** |
| G-2 test suite | debug 54 targets, **1575 passed, 0 failed**, 10 ignored. Release 1574 passed, **1 failed**, and the failing set is `{stress}` | **PASS** |
| G-3 no administrative RPC | `econ_rpc` appears only in `src/lib.rs`, which declares the module. No binary reaches it | **PASS** |
| G-4 surface off, loopback, read-only | a freshly initialized directory reports `observe   off`; the default bind is loopback | **PASS** |
| G-5 deployment procedures | `validate-deployment.ps1`: **23 of 24 on first evaluation**, failing on D-1. After the fix in §5.2: **24 of 24** | **PASS after remediation** |
| G-6 fleet harness | 9 of 9 scenarios, 3 hosts, all loopback and reported as such | **PASS** |
| G-7 documentation | `verify-docs.ps1`: 125 blocks, 71 commands, 17 config keys, 12 messages, 139 links, exit 0 | **PASS** |
| G-8 build and bundle | `build-release.ps1` then `package-testnet.ps1`: 46 files, **0 fatal dead links** | **PASS** |
| G-9 operational validation | `cluster --nodes all` PASS at 2, 3 and 5 nodes; `faults` **6 of 6 recovered** | **PASS** |
| G-10 network identity | `version` and `genesis` both report `veltris-private-testnet-1` / `00613eb9...`; the harness `identity` scenario agrees across three hosts | **PASS** |
| G-11 no key material | `git ls-files` matches no wallet, key, or secret; no `.vwlt` in the bundle | **PASS** |

**All eleven gates pass. One of them, G-5, only after this milestone fixed the
defect its own evaluation exposed.**

### 5.2 D-1 -- the defect G-5 found, and its correction

**`deploy/testnet/windows/install-node.ps1:123` names a configuration backup
with one-second resolution, and `Copy-Item` overwrites silently.**

<!-- label: source -->
```powershell
$backup = "$configPath.$(Get-Date -Format 'yyyyMMddHHmmss').bak"
```

Two re-installs inside the same wall-clock second therefore leave **one** backup
where there should be two, and the operator is not told.

Measured directly, three installs into a fresh directory:

| how the installs were spaced | backups left |
|---|---|
| back to back | **1** |
| 1100 ms apart | 2 |

**This is not a regression from milestone 5 or 6.** The file has exactly one
commit in its history -- `65046a7`, milestone 4 -- so the code is byte-identical
to the version that passed 24 of 24 then. What changed is timing: that run's
installs happened to straddle second boundaries. It is a latent defect that the
earlier run did not happen to expose, which is the ordinary way timing defects
survive a passing test.

**Severity: low, but real.** The live configuration is correct, the wallet and
chain are untouched, and nothing accumulates or duplicates. What is lost is one
*previous* configuration -- a safety net for an operator who ran the installer
against the wrong directory, which is precisely the case the backup exists for.

**Corrected, under an approved narrow scope exception.** Milestone 7 is a
documentation milestone, so the defect was reported before it was touched and
the exception was granted deliberately rather than assumed.

The fix keeps the timestamp -- it is what a person reads when scanning the
directory -- and stops relying on it for uniqueness. If the name is taken, the
next free `-2`, `-3` suffix is used, so a collision is impossible without any
dependence on the clock:

<!-- label: source -->
```powershell
$stamp = Get-Date -Format 'yyyyMMddHHmmss'
$backup = "$configPath.$stamp.bak"
$seq = 2
while (Test-Path $backup) {
    $backup = "$configPath.$stamp-$seq.bak"
    $seq++
}
```

**The scenario was rewritten to prove the property rather than sample it.** It
now runs four installs back to back with no sleep, gives them different peers so
the configurations are distinguishable, and reads the backups instead of merely
counting them: three distinct files, two holding the original peer, one holding
the peer it was changed to. Counting alone would have passed on a directory full
of identical files.

Measured after the fix, four back-to-back installs:

<!-- label: output -->
```
node.toml.20260730205811.bak      holds 127.0.0.1:28444
node.toml.20260730205812.bak      holds 127.0.0.1:28444
node.toml.20260730205812-2.bak    holds 127.0.0.1:28454
live node.toml                    holds 127.0.0.1:28444
```

Two of those three landed in the same second -- `205812` and `205812-2`. **The
collision still happens; it no longer costs anything.** That is the difference
between a defect avoided by timing and a defect that cannot occur.

### 5.3 Advisory readings

| id | reading |
|---|---|
| A-1 | Linux: **not evaluable here.** No Linux or WSL on this machine |
| A-2 | legacy `stress`: 8 of 19 runs failed at M4, 11 of 19 at M5; Fisher exact p = 0.52, and in the order-reversed design both commits failed at 4 of 6. Indistinguishable at this sample size |
| A-3 | `%TEMP%` fixtures: thousands accumulate across batteries and are cleared between runs |
| A-4 | `cargo fmt`: drift exists in files predating this phase; files created by it are formatted |
| A-5 | resources: ~10 MB working set per node, 14 threads, ~1 KB per block on disk |
| A-6 | block intervals: 1.0 s to 27.4 s observed for the same work. Noise, as expected on trivial difficulty |

### 5.4 What this evaluation does not establish

- **Nothing crossed a network.** Every reading above is from one machine.
  `all_loopback: true` appears in every harness report, and P-3 remains unmet.
- **Nothing ran on Linux.**
- **Nothing ran for longer than minutes.** P-6 remains unmet.
- **No independent party reproduced any of it.** P-9 remains unmet.

---

## 6. Verdict

**Phase 126 meets its exit criteria. Eleven of eleven gates pass, one of them
after a correction this milestone made.**

The correction is worth stating plainly rather than absorbing into a green tick:
**the exit-criteria evaluation is what found D-1.** Milestone 4 had run the same
24 scenarios and reported 24 of 24, because its installs happened to straddle
second boundaries. The gate did not pass then because the code was right; it
passed because the clock was kind. Re-running a check on a different day is what
turned that up, and the scenario has since been rewritten so the property is
proved rather than sampled.

That is the argument for gates that are re-evaluated instead of recorded once:
a passing result is evidence about the run, not about the code, until the check
is written so it cannot pass by luck.

Everything else this phase set out to do is in place: consensus untouched, no
administrative RPC, a read-only surface that is off by default, deployment
procedures that execute, a fleet harness that measures honestly, documentation
checked against the binaries, a reproducible build, and a shippable bundle.

**Nothing here makes the network public.** §3 lists ten prerequisites, none met,
and the first of them requires a new genesis -- which is a new network.

---

## 7. Related

- [Testnet-Release-Notes.md](Testnet-Release-Notes.md) -- what this build is and is not
- [Reproducible-Builds.md](Reproducible-Builds.md) -- the narrow claim "reproducible" makes here
- [Public-Testnet-Architecture.md](../testnet/Public-Testnet-Architecture.md) -- components and trust boundaries
- [Multi-Host-Validation.md](../testnet/Multi-Host-Validation.md) -- the harness behind G-6 and P-3
- [Deployment-Guide.md](../testnet/Deployment-Guide.md) -- the procedures behind G-5
- [Infrastructure-Requirements.md](../testnet/Infrastructure-Requirements.md) -- the measurements behind A-5
- [Peer-Discovery-Design.md](../testnet/Peer-Discovery-Design.md) -- the design behind P-4
