# Can the Debian VM be tested at reduced RAM, and where does a power-loss test live

Measured on 2026-12-15. Nothing was started, reverted or reconfigured.

## 1. Reduced RAM — yes, to 4096 MB, and that figure is not a guess

`veltris-m3b-deb13.vbox` records **four** `Memory RAMSize` values: `8192`, `8192`,
`4096`, `4096`. The first is the current machine; the `4096` pair belong to the
snapshot-era configurations. **This VM has already run at 4096 MB** — the earlier
project note recording it as a 4 GB guest was describing the snapshots, and the
note saying it is "configured for 8192, not 4 GB as I recorded" was describing the
current state. Both were right about different things, which is why the
discrepancy survived.

**The change is safe here, for a specific reason: there are no saved states.**
`find … -name '*.sav'` returns nothing, so the VM is powered off rather than
suspended. Changing `RAMSize` on a suspended VM either fails or discards the
saved state; on a powered-off one it is a field in the config and nothing else.
The three snapshots — `M3B-Before-Preview-20261016`,
`M3B-Preview-5Blocks-20261017`, `M3B-Before-E2RC-20261022` — carry their own
recorded memory size, so they are unaffected and reverting would restore theirs.

**Do not revert to a snapshot to obtain 4096 MB.** It would give the right memory
and destroy the current state, which is the one thing this instruction said to
preserve. Set the field instead; it is reversible by setting it back.

### The headroom, honestly

| | MB |
|---|---|
| host total | 16,226 |
| host free, with a cargo build running | **4,716** |
| host free, idle (measured earlier today) | ~6,600 |
| guest at 8192 | **does not fit, either way** |
| guest at 4096 | fits when idle (~2,500 MB spare); **does not fit during a build** |

So the operating rule is: **4096 MB, and nothing else heavy on the host.** Not
2048 — `rustc` on this crate routinely exceeds 2 GB on a single translation unit,
and a build that is OOM-killed halfway is a worse outcome than not starting.

### Disk, which is the part that does not fit

`veltris-m3b-deb13` is **67.9 GB** across four files — a 61.65 GB base plus three
snapshot diffs — against **64 GB free**. That matters for cloning it, not for
running it: running needs only the space its diffs grow into. The five Unix-only
targets and their `target/` directory need a few GB, which is available.

**But it is tight enough to be the real constraint.** Before the run, free
~10–15 GB, or the build fills the host rather than the guest.

## 2. Order of operations, so a failure is cheap

1. Confirm host free RAM ≥ 6 GB and free disk ≥ 10 GB, with no build running.
2. Set `RAMSize` to `4096`. Record the previous value in this file.
3. Start the VM. Confirm the guest sees 4 GB and that the three snapshots are
   still listed.
4. Build and run only the five `cfg(unix)` targets. Do not run the whole suite:
   the Windows gate is the run of record and a partial Linux result presented
   beside it would invite comparison it cannot support.
5. Record the result, shut down, set `RAMSize` back to `8192`.

Nothing in step 4 touches historical chain data or a real wallet; the targets are
unit tests over fixtures.

## 3. The power-loss environment — a new disk, never this one

The instruction is explicit that no production VM or historical chain store takes
part in a destructive interruption test, and the previous plan's `dm-log-writes`
approach needs a block device it is allowed to ruin.

**What to build, and nothing of it exists yet:**

* **A separate sacrificial VM.** Not `veltris-m3b-deb13`, not `Veltris-Debian13`
  (now evidence, and holding the onion identity), not `Veltris-L19-Disposable`
  unless it is re-created from scratch. A minimal Debian install is ~3 GB.
* **A second, small virtual disk attached to it — 8 GB — that holds nothing but
  the chain store under test.** The test destroys this disk's contents
  repeatedly. It must never be the disk the OS boots from, because a corrupted
  root turns a durability result into a reinstall.
* **Host I/O cache OFF on that controller** (`VBoxManage storagectl --hostiocache
  off`). Without this a `poweroff` loses only the guest's cache, and the host has
  silently already persisted the writes — the test then proves nothing and looks
  like a pass. This is the single setting that decides whether the experiment is
  real.
* **`dm-log-writes` over the sacrificial device**, so recovery can be replayed to
  *every* flush boundary rather than to wherever one kill happened to land. One
  kill samples one interleaving; the log replays all of them.

**Six things each run must establish**, carried over unchanged from the earlier
plan: the chain opens; the tip is a block that was actually written; no block
between genesis and the tip is missing; the index agrees with the blocks; a
subsequent append succeeds; and a *deliberately* corrupted store still fails —
the negative control, without which "it recovered" cannot be distinguished from
"it never checks".

## 4. Blockers, precisely

| | state |
|---|---|
| Reduced-RAM Linux run | **ready to schedule.** Needs ~10 GB disk freed and an idle host. No code or config obstacle. |
| The five Unix-only targets | **not run.** Blocked only on the above. |
| Power-loss durability | **blocked on an environment that does not exist**: a sacrificial VM plus an 8 GB scratch disk, ~11 GB, which fits in 64 GB free. Buildable on this host; not built. |
| A VM snapshot revert as a substitute | **rejected, again.** It restores a consistent image and therefore tests nothing about torn writes. |
