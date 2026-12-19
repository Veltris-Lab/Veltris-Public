# What the imported harness still needs, and what importing it would cost

The exact inventory asked for, then the two decisions it leads to. Both change a
release trust boundary, so both are presented rather than taken.

**Everything in §1 and §2 was established by RUNNING the suites.** A first pass
classified them by grepping for the paths they mention, and that pass was wrong
in five places — it counted two libraries and a fixture as suites, put two
launcher-component suites in the "needs nothing" column, and missed two
dependencies entirely. The table below is what the suites did, not what they
look like they would do.

## 1. The 40 files, by role

An earlier report said "22 `.ps1` and 10 `.mjs` suites". Three of those 32 do not
assert anything:

| role | count | files |
|---|---|---|
| Runners | 5 | `Invoke-VeltrisRegression`, `…BootstrapDiagnostic`, `…MiningAcceptance`, `…TorSafetyCheck`, `…WalletMigration` |
| PowerShell libraries | 3 | `VeltrisArgv.ps1`, `VeltrisSuiteState.ps1`, `VeltrisNodeToml.ps1` |
| Node libraries | 2 | `build-identity.mjs`, `build-identity-cli.mjs` |
| Fixture | 1 | `bootstrap-mock-node.ps1` — "a loopback stand-in for a Veltris bootstrap host", passed to the diagnostic suite as `-MockPath` |
| **PowerShell suites** | **21** | |
| **Node suites** | **8** | |
| **Total suites** | **29** | |

Plus `README.md`, `MANIFEST.sha256`, and — added this cycle —
`MANIFEST.current.sha256` and `CHANGES-SINCE-IMPORT.md`.

## 2. What each suite needs, measured

### Executable against this tree, and green: 6 suites, 382 assertions, 0 failures

| suite | result |
|---|---|
| `node-lifecycle` | **119 passed, 0 failed, 0 blocked** (was 105/8 — see §6) |
| `argument-encoding` | **118 passed, 0 failed** |
| `bootstrap-diagnostic` | **50 passed, 0 failed** |
| `tor-safety` | **44 passed, 0 failed** |
| `wallet-backup` | **31 passed, 0 failed** |
| `suite-state` | **20 passed, 0 failed** |

`wallet-backup` is worth naming: its WB5xx block is a negative control on the
integrity checker itself — one flipped byte in a wallet file is refused, and the
refusal names the integrity check rather than guessing. WB208 asserts the
passphrase never reaches the output on either path.

### Blocked, with what each is actually blocked on: 23 suites

| blocked on | suites | n |
|---|---|---|
| **`rust-oracle`** | all 8 Node suites except `build-provenance`, plus `dependency-closure` and `rust-library` | **9** |
| **launcher components** | `distribution`, `security-blockers`, `menu-e2e`, `package-identity`, `launcher-wallet-policy`, `wallet-toctou`, and — found only by running — `chainview` (`VeltrisChainView.ps1`), `txview` (`VeltrisTxView.ps1`), `verify-codec` (`VeltrisAddressCodec.ps1`) | **9** |
| **the signed release binary** | `wallet-encryption` (`-SignedExe`, mandatory), `wallet-migration` (`-ReleaseExe`) — a published artifact, not a source file, and a category the static pass missed entirely | **2** |
| **a second source tree** | `node-lock-race`, which compares the approved snapshot's binary against a `client-source-candidate` build | **1** |
| **the Windows build workflow** | `feature-matrix`, which reads `EXPECTED_FEATURES` out of `.github/workflows/open6-windows.yml` rather than spelling the feature set itself | **1** |
| **two `%TEMP%` build paths** | `build-provenance`, which hardcodes them and reports `BP401 NOT PRESENT` as a failure when they are absent | **1** |

**So: 6 green, 23 blocked, of 29 suites.** The earlier figures — "30 of 40
blocked", then "13 runnable, 17 blocked" — were both wrong, in both directions.

Two of the blocked runs are informative rather than merely blocked:

* **`node-lock-race` LR001 and LR001b PASS.** It built `veltris-node` from this
  Git tree into a temp directory and confirmed the build wrote nothing back into
  the source. Only LR002 fails, for want of the *second* tree to compare against.
  So the Git tree works perfectly well as this suite's "approved snapshot"; what
  is missing is a candidate to hold against it.
* **`feature-matrix` FM002 is a gap in Git, not in the harness.** The suite
  deliberately refuses to name the feature set itself — "spelling it here would
  make this suite agree with itself and with nothing else" — and reads it from
  the workflow that builds the Windows client. **That workflow is not in this
  repository.** For an objective of "all launch-critical controls present in
  Git", a missing build definition that declares the shipped feature set is worth
  a decision of its own.

Every blocked suite fails **closed**: `VeltrisSuiteState.ps1` classifies it
`Blocked`, which is not `Passed`. The trap recorded earlier still stands — a
blocked `.mjs` suite exits 0 while printing `failed: 1`, so anything reading the
exit code alone misreads it as a pass. The runner reads stdout, which is why it
does not.

## 3. What `rust-oracle` is — and the finding that matters more than the import

27 files, 522 KB, no build output, clean on every sensitive-material pattern:
no private keys, no absolute home-directory paths, no wallet files. Eleven binaries that
generate and check test vectors, and **three library modules that are not test
code at all**:

| module | what its own header says |
|---|---|
| `rpc_guard` | "the HTTP-level admission check the approved `econ_rpc::server` does **not** perform" |
| `rpc_policy` | "without this a bound endpoint with no token serves `sendtoaddress` and `stop` to every process on the machine" |
| `bounded_http` | written because tiny_http "charged 1,433 MiB for a request whose body was never sent and had no absolute read deadline" |

Checked against this tree rather than taken on trust:

* `rpc_guard`, `rpc_policy`, `bounded_http` — **no file, and no reference, in
  `src/`.**
* `bounded_http`'s byte cap **is** answered: `http_util::read_body_capped` caps
  the body. Its **deadline is not**: `reader.take(N+1).read_to_end(..)` has no
  time bound, so a sender dribbling bytes holds a worker thread. With a bounded
  worker pool that is the service.
* `rpc_policy`'s finding **stands in full.** `econ_rpc::methods` dispatches from
  a flat `match`; `sendtoaddress` is line 149. There is no per-method
  authorization anywhere in `src/` — the only `is_authorized` is
  `econ_pool`'s mining-session check, which is unrelated. The Phase-119
  hardening that *does* exist is a per-IP token bucket: it limits how often an
  unauthenticated caller may call `sendtoaddress`, not whether it may.

**Severity, stated precisely: latent, not live.** `econ_rpc::RpcServer` is bound
only by `econ_ops/bench.rs` (loopback, ephemeral port) and by tests. No shipped
binary serves it. So this is not an exposure today — it is a **gate on ever
activating the economic RPC service**, and it would become live the moment that
service is switched on.

That is worth more than the import question: whatever is decided below, *this*
is a launch-critical control that is missing from Git, and the objective is to
have all of them present.

## 4. Decision 1 — how, or whether, to import `rust-oracle`

The obstacle is one line of its manifest:

```toml
veltris = { path = "../vendor/snapshot-package-v6.3/snapshot" }
```

It compiles against a **vendored copy of the approved snapshot** — a whole second
copy of the client source. Importing that copy is excluded by this cycle's own
restrictions (historical snapshots) and would put two client trees in one
repository, which is worse than the problem it solves.

Its own manifest explains, at length, why it was not simply repointed at the
candidate: the oracle exists to be an **independent** authority, and compiling it
against the thing it checks "would have made it agree with whatever it was meant
to check".

Three options. **Each changes a release trust boundary, so none is taken.**

**(a) Import the crate and repoint the path at this tree (`path = ".."`).**
One line. No vendored snapshot. Unblocks 9 suites immediately.
*The cost:* the oracle stops being independent of what it audits. Its vector
suites would then be checking the client against itself, which for the
vector-generating binaries is close to meaningless. The RPC suites keep most of
their value, because they test a *server's behaviour over a socket*, not a
computation.

**(b) Import only the three security modules, as client code.**
This is the option that closes the actual gap: `rpc_guard`, `rpc_policy` and a
read deadline would become part of the shipped client and the economic RPC could
eventually be activated behind them.
*The cost:* it is a change to the client's security surface, not a test import,
and it needs its own review. `rpc_policy` fails closed — no token configured
means no wallet method at all — so it cannot be added silently: anything that
expects today's unauthenticated behaviour would break, which is the point.

**(c) Import nothing; leave 9 suites blocked and the gap recorded.**
*The cost:* the release candidate's own objective is unmet, and the blocked
suites stay blocked indefinitely.

**Recommendation: (b) now, (a) later or never.** (b) closes a launch-critical
control gap; (a) buys test coverage at the price of the independence those tests
derive their worth from. If (a) is taken it should be with the vector binaries
explicitly discounted.

## 5. Decision 2 — the launcher component set

34 files, 992 KB, clean on every sensitive-material pattern. `launcher.ps1` is
about 100 KB; the rest are components and policy. `Verify-VeltrisPackage.ps1` is
**not** in the cycle-27 snapshot at all — the surviving copies are in older
`dist-candidate/` trees, so two suites depend on a file this import would have to
reach further back for.

This is a larger question than the oracle, because the launcher is **the shipped
Windows product**, not test infrastructure. Importing it means the Git repository
becomes the authority for the launcher, superseding the review snapshot — which
is arguably exactly what "one integrated release candidate" means, and is also a
far bigger change than the 40-file harness import was.

**Recommendation: decide it separately, and not this cycle.** The 8 suites it
blocks are launcher tests; they are blocked because the system under test is not
here, which is an honest reason rather than a defect. Importing a megabyte of the
shipped product to make its own tests runnable deserves its own review, not a
paragraph at the end of a harness decision.

## 6. What was done without approval, because it needed none

`node-lifecycle.tests.ps1`, corrected to the verified Git contract: **105 passed /
8 failed → 119 passed, 0 failed, 0 blocked**, six assertions added rather than
any removed. See `harness/CHANGES-SINCE-IMPORT.md`, which now records every
divergence from the import and is enforced by
`tests/harness_guard.rs::every_divergence_from_the_import_is_explained`.
