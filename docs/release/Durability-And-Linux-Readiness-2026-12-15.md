# Linux readiness, and a power-loss test that actually cuts power

Two separate acceptance requirements, answered separately. Nothing below has been
run; no VM was started and no snapshot was touched.

---

# Part 1 — can the five Unix-only targets run on the available Debian VM?

**Disk: yes. Memory: not as the VMs are currently configured.** The disk figure
was the one in doubt and it is fine; the memory figure was not checked before and
it is the blocker.

## Disk

| | |
|---|---|
| Needed in the guest | **12 GB** (tracked source 10.1 MB, registry 86 MB, dependency rlibs 755 MB, `libveltris` 244 MB, test binaries, slack) |
| Needed on the host | **15 GB**, and the host is the binding constraint: these are dynamically allocated differencing disks, so the guest's growth is the host's |
| Host free now | **66.2 GB** of 930.5 GB (92.9% used) |
| Verdict | **adequate, with 4× margin** |

The 17 GB `target/debug` measured on Windows does **not** carry over: 9.9 GB of it
is `*.pdb`, which is MSVC-only. On Linux the debug info is inside the binaries and
the whole tree is far smaller. Sizing the guest from the Windows number would
have asked for roughly three times what is needed.

If more headroom is wanted, `cargo clean` in this repository frees about 21 GB
and destroys no evidence -- `target/` is build output, reproducible from source.

## Memory — this is the part that is not ready

| | |
|---|---|
| Host RAM | **15.8 GB total, 6.6 GB free** at the time of writing |
| `Veltris-Debian13` configured RAM | **8192 MB** |
| `veltris-m3b-deb13` configured RAM | **8192 MB** |
| Verdict | **an 8 GB guest does not fit in 6.6 GB of free host RAM** |

Starting either VM as configured would, at best, force the host to page heavily
through a Rust build -- and a build that dies of memory pressure looks exactly
like a build that dies of a code defect. An earlier note in this project recorded
these VMs as 4 GB; they are not, and that is worth correcting wherever it was
written down.

Three ways forward, none of them taken here because each changes a VM that holds
historical evidence:

1. **Free host RAM and run at 8 GB.** 15.8 − 8 = 7.8 GB for Windows, which is
   workable on an otherwise idle host. No VM configuration changes. Preferred.
2. **Lower the guest to 6 GB and build with `-j2`.** A settings change, reversible,
   no disk touched. Second choice: fewer parallel codegen units is slower but
   bounded, and 6 GB is comfortable for this crate.
3. **4 GB.** Not recommended. `rustc` linking this crate with four parallel jobs
   has a real chance of being killed, and an OOM kill mid-link is one of the
   failure modes hardest to tell from a genuine defect.

## Which VM, and what it must not disturb

**`veltris-m3b-deb13`.** 63.26 GB on disk, 3 snapshots, powered off. Chosen over
`Veltris-Debian13` for one reason that has nothing to do with specs: the
`Veltris-Debian13` snapshot `{08f7f0fe…}` is now known to hold the public-testnet
onion identity (see `Onion-Identity-Recovery-2026-12-15.md`). That VM is evidence
until the identity has been recovered and backed up, and it should not be started,
reverted or have a snapshot taken on it before then.

One thing the disk scan turned up about this VM, recorded because it would be
worse to find later: one of its snapshots, `{07c7a95d…}`, carries
`hs_ed25519_secret_key` in 8 lines -- some hidden service existed in that guest.
It is **not** the Veltris bootstrap: `veltris-bootstrap` appears zero times on
that disk, and the bootstrap identity is attributable to `Veltris-Debian13`
alone. Taking a NEW snapshot before the run is additive and destroys nothing, so
the plan below is unaffected -- but nothing on this VM should be reverted or
deleted either.

**Not `Veltris-L19-Disposable`**, whatever its name suggests: 1 GB RAM, 2 CPUs,
`SATA-0-0` is `none`, state `aborted`. It has no boot disk attached and cannot
build Rust.

## The run

Take a new snapshot of `veltris-m3b-deb13` first, so the run is undoable without
discarding anything that exists; copy the tracked source in (`git archive`, not a
shared folder -- a shared folder puts the host's filesystem semantics underneath a
test about Unix filesystem semantics); `cargo test --offline --locked` the five
targets:

```
econ_node_send_encrypted   wallet_decrypt_cli   wallet_migrate_cli
wallet_pty_cli             multihost_remote_control
```

Four exercise wallet credential paths that have no Windows equivalent, and
`wallet_pty_cli` needs a real pty, which is the whole reason it cannot run here.
`multihost_remote_control` is the one that matters most for the signing story: it
is remote control over a Unix socket, and it is the Unix counterpart of the
Windows named-pipe work in `win_sign_ipc`.

---

# Part 2 — power-loss durability, on sacrificial storage

## Why a snapshot revert is not a test

A VirtualBox snapshot is a *consistent* image: it is taken between operations,
with the guest's view of its own storage intact, and reverting restores exactly
that. The on-disk state it produces is one the node could have reached by being
shut down cleanly. Nothing is torn, no write is half-applied, no `fsync` is lost.

So reverting a snapshot tests that the node can start from a state it already
knew how to start from. The question is the opposite one: **can it start from a
state it never intended to be in?** That needs a write to be cut in the middle,
which a snapshot cannot produce by construction.

## Three tests, in increasing order of what they prove

### Test A — hard power-off of the guest, host cache disabled

The coarse, cheap, repeatable one.

```
VBoxManage storagectl <vm> --name SATA --hostiocache off
```

This is the step that makes the test real. With the host I/O cache **on**,
VirtualBox may hold the guest's writes in Windows' cache, so killing the VM loses
nothing the guest had flushed and the test silently passes. With it **off**, the
guest's `fsync` becomes a real flush and a kill is a real power cut.

Then, while the node is mining and writing:

```
VBoxManage controlvm <vm> poweroff
```

which terminates the VM process at once -- no ACPI, no guest shutdown. Restart,
and assert. Repeat across the interesting moments: mid-block-commit, mid-wallet
write, mid-`wallet encrypt`, during a reorg.

**What it proves:** the node survives losing power at a moment nobody chose.
**What it does not:** that it survives at *every* moment. The kill lands wherever
it lands, and the interesting window may be a few milliseconds wide.

### Test B — `dm-log-writes`, the one that is actually rigorous

Linux's device-mapper can record every block write with its flush and FUA flags
and then replay the log to **any** point. That turns "did we get lucky" into
"every prefix of this workload recovers":

```
dmsetup create vlog --table "0 <sectors> log-writes /dev/<sacrificial> /dev/<log>"
# run the node against /dev/mapper/vlog
# then, for each recorded flush:
dmsetup message vlog 0 mark <n>
replay-log --log /dev/<log> --replay /dev/<sacrificial> --limit <n>
# mount, start the node, assert
```

**This is the test that answers the acceptance requirement**, because it does not
depend on where a kill happened to land. Every flush boundary becomes a
power-loss point, and the node is asked to recover from all of them.

A cheaper cousin, `dm-flakey`, drops writes after a timeout and is useful for a
quick "does an `fsync` failure get noticed or swallowed" check -- a node that
ignores a failed `fsync` is a node that believes it is durable when it is not.

### Test C — pull the plug, literally

An external USB drive as the data directory, mining, and the cable out. The one
test with no emulation anywhere in it: the write cache is a real device's, the
power loss is real, and the firmware behaves as that firmware behaves. Slow and
awkward, so it is the confirmation that A and B were not both wrong in the same
way, not the main instrument.

## What every variant asserts

After each interruption the node must:

1. **start at all** -- no manual repair, no "delete the chain directory and
   resync", no interactive prompt;
2. **report a tip it had actually committed** -- a height at or below the last
   block it durably wrote, never above;
3. **never report a tip it had not committed**, which is the one failure that is
   worse than refusing to start: a node that claims height N without block N
   serves a lie to its peers;
4. **have a wallet that opens**, with the same address and the same spendable
   set, or a wallet that is plainly reported as damaged -- never one that opens
   and is silently short;
5. **leave no half-written wallet** -- the atomic-write path is
   `fs_atomic`/`win_private`, and this is the test that it works when the write
   does not finish;
6. **carry its data-directory lock correctly** -- a lock left behind by a killed
   process must not prevent a restart, and must not let two nodes in.

Assertions 3 and 4 are the ones that would be reported as a bug rather than a
rough edge.

## Sacrificial storage

A dedicated VHD, a spare partition, or a USB stick whose entire contents are
expendable. Never the host's system volume, never anything under
`veltris-launch-backup`, never a VM disk that holds evidence -- and after the
onion finding, **specifically not** `Veltris-Debian13`. The chain and wallets used
are fixtures mined for the test: no historical chain data, no real wallet, and
nothing that cannot be regenerated by the test itself.

## Status

Test A is runnable here once the memory question in Part 1 is settled. Test B
needs `dm-log-writes` and `replay-log` in the guest, which means `linux-modules-extra`
and `xfstests-dev` -- an install, which is a decision rather than a step. Test C
needs hardware and a person at the machine.

**This stays open as its own acceptance requirement**, separate from the Windows
regression and from the Linux targets in Part 1. None of the three has been run.
