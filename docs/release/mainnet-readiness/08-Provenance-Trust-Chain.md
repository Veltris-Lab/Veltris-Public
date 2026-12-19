# The artifact trust chain

**Final candidate: `c4e245f0369e3ecf3c77e4724fd990ef2654fe31`.** 2026-12-16.
Verification only. Nothing signed, published or distributed.

---

## 1. The comparator, restored

| | |
|---|---|
| source | `codex-rereview-2026-12-11-CYCLE27/Compare-VeltrisBuild.mjs` — the same snapshot the 37-file harness import came from |
| sha256 | `933ce83a864ca19c59ab4b9832966a891d454df4a406e5c66390a488bf2768f0` |
| size | 30,299 bytes, pure LF (0 CR) |
| imported to | `harness/Compare-VeltrisBuild.mjs`, **byte-for-byte**, no adaptation |
| import commit | `c4e245f` |
| dependencies | `node:fs`, `node:crypto` — built-ins only |

**Stability:** byte-identical in the CYCLE20, CYCLE24, CYCLE26 and CYCLE27
snapshots, so this identity is not snapshot-specific.

**Why it was missed.** The import took `suites/` (22 `.ps1` + 10 `.mjs`) plus the
five top-level `Invoke-Veltris*.ps1` runners. The comparator sits at the snapshot's
**top level** and is neither a suite nor a runner, so it fell between the two
selections. The import commit never mentions it.

**Safety**, on the same six checks the original import ran — all zero: private-key
blocks, passphrase assignments, `veltris-launch-backup` references,
`%LOCALAPPDATA%` literals, `.onion` addresses, host-specific absolute paths.
`.gitattributes` already carries `harness/** text eol=lf`, so the digest holds in
a fresh clone.

**It is not a digest comparison and must not become one.** It parses PE structure and
accounts for every differing byte, accepting exactly three source-independent causes
— the `TimeDateStamp`/`CheckSum` and debug directory, the per-link CodeView
`RSDS` GUID, and advisory import `HINTS` — while requiring `.text`, `.data`,
`.pdata` and `.reloc` to match exactly. One unexplained byte refuses.

## 2. Negative controls — the suite now runs

**50 passed · 0 failed · 50 unique ids · exit 0.**
Previously **0 passed / 2 failed / 49 NOT EXECUTED**.

Besides the comparator, the suite needed its three host-specific inputs
parameterized — the validated release binary, and the two `%TEMP%` rebuild paths
that the cycle-28 import recorded as its **one open defect**. Each is now an
environment override with the former literal as the default:

`VELTRIS_SIGNED_RELEASE` · `VELTRIS_REBUILD_COMMIT2` · `VELTRIS_REBUILD_SNAPSHOT`

**No check was altered.** Behaviour on the original machine is unchanged. A 3.3 MB
signed release binary does not belong in Git, which is why this is parameterization
rather than import. The preserved inputs:

* signed release `7a239e5abcd03e0b8692a4604e626f3b2e3dfd0a07575474cf984941ec8bb854`, 3,341,312 bytes
* commit-2 rebuild `a10c434f…`, 3,341,312 bytes
* snapshot rebuild `eacf75ff…`, 3,330,048 bytes

The ten control classes the directive names are covered by the 50 ids. The suite's
own totals are authoritative; my earlier count of "51 ids" included `BP000`, which
is the catch-all printed when the suite cannot run at all.

## 3. The packager now fails closed

Both cycle-28 findings corrected and retested against the rebuilt binary:

| finding | before | after |
|---|---|---|
| a missing inventory binary | `WARNING`, **exit 0** | **exit 1**, naming it |
| source identity unestablished | records `"unknown"`, **exit 0** | **exit 1** |

Enforced: every inventory binary required; empty, unreadable, or
altered-while-copying artifacts are defects; the manifest commit must match the
checked-out commit **and** the tree must be clean; and every artifact must postdate
the newest source file. `--allow-incomplete` downgrades the refusal to a loud
warning for deliberate partial bundles; `--built-after` sets the freshness floor
explicitly. **Cargo's own diagnostics and exit status are untouched — this tool
never invokes cargo.**

Tests 6 → 10, including a **positive case** so the two refusal tests cannot pass by
refusing everything. Controls P1 and P2, each refusal neutralized in turn: **exactly
the intended test fails**, 9 passed / 1 failed both times.

## 4. Build provenance across the two builds

Only **one** executable-affecting file changed between `2f9eb80` and `c4e245f`:
`src/package.rs`, which is **bin-only** (`[[bin]] name = "package"`, absent from
`lib.rs`). Everything else is documentation or harness.

**All 23 artifacts have different SHA-256 digests between the two builds.** That is
the whole reason the comparator exists: an MSVC release build is not bit-reproducible,
so a digest comparison answers only "no" and never "why".

Running the comparator on every artifact:

| verdict | count | artifacts |
|---|---|---|
| **PROVENANCE ESTABLISHED** — every differing byte explained | **18** | devnet, faucet, frozen-soak, genesis-search, gpu-miner, miner, net-sim, pool, soak, storage-cert, stress, veltris-faucet, veltris-frozen-node, veltris-node, veltris-ops, veltris, veltrishash, wallet_gen |
| **changed**, 14 unexplained bytes | 4 | attack-sim, bench, fuzz-smoke, node |
| **changed**, 21,544 unexplained bytes | 1 | package |

### The 14 bytes, resolved rather than waved away

They are in `.rdata`, and decoding them ends the question:

```
0x32 0x66 0x39 0x65 0x62 0x38 0x30  =  "2f9eb80"
0x63 0x34 0x65 0x32 0x34 0x35 0x66  =  "c4e245f"
```

**The embedded git commit — 7 characters, twice, in each of the four binaries.**
Confirmed by searching the binaries directly: `2f9eb80` occurs twice in the old
`node.exe`, `c4e245f` twice in the new one.

The mechanism is `env!("VELTRIS_GIT_COMMIT")`, set by `build.rs`, read at
`src/explorer.rs:193` and `src/rpc.rs:68` — two call sites, hence two occurrences.
The four affected binaries are exactly those that link those modules: `node` uses
both, and `attack-sim`, `bench` and `fuzz-smoke` each call `explorer::render`.

**This is a provenance feature, not a defect: those four artifacts carry their own
source identity, and an auditor can read the commit out of the binary.** The
comparator is right to refuse to call them identical — they genuinely differ, by
precisely the bytes that name their source.

`package.exe`'s 21,544 bytes are the actual source change, which is what a real
change looks like next to 14.

## 5. Consensus and AP1 on the final candidate

* **The twelve protected modules — PASS.** `git diff --stat 58353ac..c4e245f` →
  **empty**; `58353ac` remains the only commit touching them.
* **AP1 excluded.** `default = []`; `ap1-client.exe` **absent** from the final
  build and never mentioned in its log; **23 of 24** declared targets built.

## 6. What an auditor can now do

1. Check out `c4e245f`, build with the pinned `1.97.0` toolchain.
2. Run `node harness/Compare-VeltrisBuild.mjs <ours> <theirs>` on each artifact.
3. Expect **PROVENANCE ESTABLISHED** for every binary that does not embed the
   commit, and **exactly 14 bytes** — decoding to the two commit strings — for
   `node`, `attack-sim`, `bench` and `fuzz-smoke`.
4. Run the 50-control provenance suite with the three environment overrides.
5. Package with `package.exe`, which now **refuses** rather than warns.

**What this does not establish:** bit-for-bit reproducibility, which the three
accepted causes explicitly concede; anything about Linux, where none of this has run;
and the signature chain, which is unauthorized and untouched.
