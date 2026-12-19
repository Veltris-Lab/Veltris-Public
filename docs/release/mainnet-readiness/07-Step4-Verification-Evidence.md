# Step 4 — provenance and artifact verification evidence

**Executed 2026-12-16.** Verification only; nothing signed, published or deployed.

---

## 1. Git and source identity

| item | value |
|---|---|
| HEAD | `2f9eb80a07df7e32e7aa95d7789cb82967e4d5e3` |
| branch | `release-candidate/cycle28` |
| committed | 2026-12-16 01:53:49 +0300 |
| ahead of `main` | **99 commits** (I previously said 100 — the correct figure is 99) |
| pushed | **no.** `git ls-remote --heads origin release-candidate/cycle28` → 0 refs |
| working tree | clean apart from the 4 approved untracked items and this cycle's doc corrections |

**The twelve protected consensus modules — PASS.**
`git diff --stat 58353ac..HEAD` → **empty**. The only commit touching them since
`3bba3eb` is `58353ac` ("fix: isolate transaction variant rejections"), the
reviewed H-3 exception.

**Economics — unchanged.** `src/types.rs` byte-identical to the baseline.
`src/lib.rs` shows 34 insertions, and **all 34 are module declarations and doc
comments** (`anonymous_admission`, `conn_trace`, `economic_gpu`, `fs_atomic`,
`http_util`, `win_private`, `win_nt`, `win_sign_ipc`) — no supply, genesis,
difficulty, emission or transaction-economics change. Live values confirmed:
`MAX_SUPPLY_VLTR = 40_000_000`, `INITIAL_BLOCK_REWARD_VLTR = 100`,
`HALVING_INTERVAL_BLOCKS = 210_000`, `STARDUST_PER_VLTR = 100_000_000`.

**AP1 exclusion — verified at three levels, the third being the strongest:**
1. `Cargo.toml`: `default = []`.
2. `src/lib.rs`: `#[cfg(feature = "experimental-ap1")] pub mod anonymous_admission`.
3. **The `ap1-client` binary is absent from the release output.** It carries
   `required-features = ["experimental-ap1-adapter"]`; cargo never attempted it and
   the build log never mentions it. **Absence here is the exclusion working, not a
   build fault** — established by reading the declaration, not assumed.

**Cycle 7–28 security corrections — all present**, each verified at its real
location: owner-only wallet DACL (`win_private`), handle-relative operations
(`win_nt`), atomic replacement (`fs_atomic`), wallet lock states, the bounded HTTP
transport with read deadline / head cap / occupancy permit, the observer and both
faucets off `tiny_http`, authenticated IPC (`win_sign_ipc`), Argon2 +
XChaCha20-Poly1305, the provenance comparator, and the **C10 data-directory lock
race** — `econ_chain.rs:536`, `FrozenDirLock::acquire_within_typed(&dir, lock_wait,
!read_only_access)`, so a read-only caller no longer takes the exclusive lock.

## 2. Release build and artifacts

Built in an **isolated disposable directory** with an explicit `CARGO_TARGET_DIR`,
never the repository's own `target/`.

| input | value |
|---|---|
| toolchain | `rustc 1.97.0 (2d8144b78 2026-07-07)`, `cargo 1.97.0`, pinned in `rust-toolchain.toml` |
| `Cargo.lock` sha256 | `e6eab254ae17f4b2005002eba7eff22ac22e11f2c87084697feb81583bada2a5` |
| `Cargo.toml` sha256 | `5ec9d97795993ef5833f7f53dbf511adaa0c03a7704a51adb890129ee87e102b` |
| locked packages | 91 |
| command | `cargo build --offline --locked --release` |
| **exit** | **0**, 16 warnings, **0 errors**, 1m23s |

Security-relevant dependency identities: `ed25519-dalek 2.2.0`,
`curve25519-dalek 4.1.3`, `argon2 0.6.0`, `chacha20poly1305 0.11.0`,
`sha2 0.10.9`, `sha3 0.10.8` (AP1-only), `tiny_http 0.12.0`, `zeroize 1.9.0`,
`subtle 2.6.1`, `rand_core 0.6.4`.

**23 of 24 declared `[[bin]]` targets built**; the 24th is `ap1-client`, correctly
excluded. Each was verified to **exist on disk** rather than inferred from the exit
code. Digests (first 16 hex):

```
  attack-sim.exe        4623872  99f658420d94a597…
  bench.exe             1725440  99a65891301beea7…
  devnet.exe             499712  7dd0a97ffa06054b…
  faucet.exe             443904  070498685309526f…
  frozen-soak.exe        526336  a1ba752f9501fe3c…
  fuzz-smoke.exe        2712576  1cf8b370706297a9…
  genesis-search.exe     439808  0a688a876af06a19…
  gpu-miner.exe          644096  c7cddef9d6b97aca…
  miner.exe              478720  7ac79c25e3127148…
  net-sim.exe            943616  77b9dc70c798a76e…
  node.exe              2626560  eb7027ba839dbb2d…
  package.exe            454656  a6ef15bf033c4d16…
  pool.exe              1196544  6d93493ec54105b8…
  soak.exe              1394176  d4b7233775f9ed15…
  storage-cert.exe       574976  cf83654c68eaaefc…
  stress.exe             509952  c1807b9eb1858787…
  veltris-faucet.exe    2830336  6112183de6aa99f9…
  veltris-frozen-node.exe     527872  9d32cce4444b63a4…
  veltris-node.exe      3237376  ae05df69c2ff6e07…
  veltris-ops.exe       3997696  9d21753972075e05…
  veltris.exe            929280  c8bd9ed3441b44fa…
  veltrishash.exe        341504  71539e13bb36589d…
  wallet_gen.exe         238592  8b84c6dd8b4c3961…
```

Combined 31,897,600 bytes.

**Artifact-to-source provenance.** The packager's manifest records
`"git_commit": "2f9eb80"`, matching HEAD, with `"build_date": "2026-12-15"` (UTC;
the commit is 01:53 +0300) and `"mainnet_launchable": false`. Its recorded digests
were compared against my own independent `sha256sum` of the same files and **match
exactly** for all 11 distributed binaries. The distribution ships 11 of the 24
targets by design.

**Platform-dependent output:** every artifact is `windows-x86_64` PE. No
cross-platform or deterministic-rebuild comparison was attempted, so **these digests
establish identity on this host only**; they are not a reproducibility claim.

## 3. Provenance negative controls

| # | control | result |
|---|---|---|
| 1 | **unexpected artifact location** | **FINDING.** A moved binary yields `WARNING: 1 binaries not found` and **exit 0**. The manifest is still produced. Only *all* binaries missing is fatal (`packaged.is_empty()`). |
| 2 | **stale build identity** | **PASS in principle.** `git_commit` is recorded and comparable; it matches HEAD, so this package is current. **But no tool in this repository performs the comparison** — see §3.1. |
| 3 | **missing source fingerprint** | **FINDING.** Run outside a git repository the packager records `"git_commit": "unknown"` and **exits 0**. A verifier must reject `"unknown"` explicitly; the packager will not. |
| 4 | **wrong digest** | **PASS.** Corrupting one entry: `sha256sum -c` exits 1 with `veltris.exe: FAILED` and `WARNING: 1 computed checksum did NOT match`. Intact: 11 OK, exit 0. |
| 5 | **altered executable** | **PASS for detection.** One flipped byte at offset 4096 changed `8b84c6dd…` → `ef87ac66…`. The packager **records** the new digest rather than comparing it, so detection depends on an external baseline. |
| 6 | **failed build** | **PASS, and the trap demonstrated.** A deliberate type error gave `cargo exit=101`, `error[E0308]` — and `bench.exe` remained on disk **byte-identical** to the pre-failure build (`99a65891…`). **An existing executable is not proof of a current build.** Source restored; tree clean. |

### 3.1 The provenance suite is BLOCKED, and this is a release blocker

`harness/tests/build-provenance.test.mjs` declares **50 controls across 51 ids**
and mutates bytes to prove them load-bearing. On this source it reports:

**0 passed · 2 failed · 49 NOT EXECUTED.**

It fails at its own prerequisites and stops:

* `BP001` — `harness/Compare-VeltrisBuild.mjs` **absent**. `harness/` contains no
  `.mjs` files at all.
* `BP002` — `s5-evidence-freeze-2026-11-17/package/veltris-node.exe` **absent**.

The comparison tool and the reference binary live **outside this repository**, so
the automated provenance verification cannot run here. Controls 2 and 5 above are
"detectable in principle, not automated" **for exactly this reason**. Classified as
blocked, not passed and not failed.

## 4. Public-testnet history reconciliation

**Resolution: two separate chains, both named `veltris-public-testnet-1`, and my
previous report contained an interpretation error.**

| claim | classification | exact source |
|---|---|---|
| Network `veltris-public-testnet-1`, magic/chain id `0x564C5443` | **VERIFIED** | `src/econ_node/public_testnet.rs:62,66` |
| Genesis hash `005f52bbf8b19404486ab415fa43616e3b496f3f2f0d60f99cb3fccfce05a0ab` | **VERIFIED** | `public_testnet.rs:108`, byte-identical to the disclosure |
| Genesis timestamp `1793808250` = 2026-11-04T16:04:10Z, nonce `28` | **VERIFIED** | `public_testnet.rs:102,105` |
| Founder-mined block at **height 1**, 2026-11-12 | **VERIFIED** | `docs/public/prepared-2026-12-15/01-founder-mining-disclosure.md`; commit `1240b58` body |
| **100 VLTR** subsidy, no premine | **VERIFIED** | `INITIAL_BLOCK_REWARD_VLTR = 100`; genesis allocates nothing |
| A chain store decoded at height 1 | **VERIFIED** | commit `1240b58`: *"the live chain store, whose genesis slot in headers.vfcs reads 1793808250"* |
| **Block-1 tip hash `00a316c1f3fb42fb…`** | **UNAVAILABLE** | project record only. The disclosure **already withheld it from its own table**, stating the node was shut down 2026-12-05 and the chain has not been readable since |

### Why the two records differ — and why I was wrong

The 2026-10-14 rehearsal logs identify themselves as
`veltris-node 0.1.37 — veltris-public-testnet-1` with genesis
`00d3be31aa87f2c3d7631d4dacbbe08c469410c6cdbb362bce9db5fde7f57821`.
**That hash has never been in `public_testnet.rs`** (`git log -S` over all
history: no commits). It is a pre-ceremony throwaway genesis, under the same network
*name*, three weeks before the real launch.

So **both height-1 facts are true and they are different artifacts.** My previous
report said the height-1 figure "belongs to the 2026-10-14 rehearsal," implying the
November record was a misreading of the rehearsal. **That was an interpretation
error on my part**, and it produced a second, worse one: I cited
`src/econ_node/testnet.rs`'s constants (`1785196800` / nonce `37`) as the public
testnet's genesis in three documents, when that file is the **private** testnet
(`veltris-private-testnet-1`, magic `0x564C5450`). **Corrected in all three.**

### Corroboration

Commit `1240b58` ("restore: the historically launched public-testnet constants")
restored these values from the frozen Cycle 27 reviewed source, byte-identically,
and records verification against **three independent records**: the sealed ceremony
transcript (reveal 2026-11-04); the commit-reveal chain, which **still verifies** —
`commitment-inputs.txt` sha256 `6562077d…b5913`, commitment published in issue #3
on 2026-11-02, transcript digest `6466086a…e26baf`, so the values were fixed **two
days before disclosure**; and the live chain store itself.

**No historical data was altered and no resolution was invented.** The tip hash
stays **unavailable** until the chain is read.

## 5. Remaining release blockers

| blocker | severity | note |
|---|---|---|
| **M-11 audit not commissioned** | **critical** | root of M-12 and M-30 |
| **M-22 at zero** | **critical** | 0/90 days, 0/10 operators, 0/3 survival events |
| **Provenance suite blocked** | **high** | 49 controls cannot run; the comparator is not in the repository |
| Packager exits 0 on missing binaries | medium | §3 control 1 |
| Packager exits 0 with `git_commit: "unknown"` | medium | §3 control 3 |
| Candidate not pushed | medium | 99 commits exist only on this host |
| Live two-account IPC unverified | medium | needs elevation |
| Five `#![cfg(unix)]` targets never executed | medium | |
| No power-loss durability evidence | medium | |
| Block-1 tip hash unavailable | low | pending chain recovery |

## 6. Evidence for the independent auditor

Suitable to hand over as-is: the commit and toolchain identities (§1), the twelve-module
proof commands (§1), the artifact digest table (§2), the six negative-control results
including the two packager findings (§3), the blocked-suite classification (§3.1), and
the reconciliation with its per-claim classification (§4).

**What the auditor must not be given as assurance:** these digests are
single-host identity, not reproducibility; the provenance suite did not run; and the
packager's exit code does not certify completeness.
