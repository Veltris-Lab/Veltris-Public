# Start here

You have the Veltris public testnet. This page is the whole of what a first-time
participant needs; everything else in `docs/` is reference.

**Testnet coins have no value, cannot be bought or sold, and do not carry to
mainnet.** Nobody is promising you anything in return for taking part.

---

## 1. Check the download

Compare the files against `SHA256SUMS.txt`.

Windows (PowerShell), from this folder:

```powershell
Get-FileHash veltris-node.exe -Algorithm SHA256 | Format-List
```

Linux or macOS:

```sh
sha256sum --check SHA256SUMS.txt
```

Read `SHA256SUMS.txt.UNSIGNED` before you trust any of this. **The checksums are
not a publisher signature.** They prove the files are not corrupted; they do not
prove who made them. Until a signature ships, treat this build as unauthenticated
and get it only from the official repository. `docs/release/Verifying-Downloads.md`
explains the difference and what to do once a signature exists.

## 2. Open the launcher

The program you want is **`veltris`** (`veltris.exe` on Windows). The other three
executables are for node operators and are driven by it — you do not run them
yourself.

It is a terminal program, not a window. Open a terminal in this folder and run:

```powershell
.\veltris.exe help
```

## 3. Set yourself up

```powershell
.\veltris.exe setup
```

This creates one folder (`veltris-data`), a configuration, and a wallet, and
shows you your receive address.

The node asks for a wallet passphrase — the node itself, not the launcher, so
your passphrase never passes through the launcher or onto a command line.

> **There is no seed phrase and no recovery.** If you lose the passphrase, the
> wallet is gone. Write it down somewhere that is not this computer.

Running `setup` again never replaces an existing wallet. If a wallet is already
there it says so and keeps it.

## 4. Check your environment

```powershell
.\veltris.exe doctor
```

It reports your node version, network, ports, peers and GPU. Warnings are normal
on a first run — in particular it will tell you that **no peers are configured and
this release carries no seed list**, which is true: somebody already on the
network has to give you an address before your node can synchronize.

## 5. Run the node

```powershell
.\veltris.exe start
```

Add `--mine` to mine on one CPU core. **Ctrl-C stops the node** — that runs its
own clean shutdown, and starting again picks up where it left off.

In another terminal:

```powershell
.\veltris.exe status
```

That shows what the node is actually doing: height, tip, peers, whether it is
synchronizing, your balance and whether mining is on. It reads this from the node
itself, so a different program sitting on the same port is never reported as a
healthy Veltris node.

## 6. Back up the wallet

```powershell
.\veltris.exe backup
```

Do this before you mine anything you would mind losing.

---

## What you cannot do yet

**You cannot send transactions.** The node refuses to sign on the public testnet,
and that refusal is deliberate, not a bug or a missing setting. You can mine,
receive, read balances and follow the chain. `docs/SIGNING-TRUST.md` explains why
and exactly what would change it.

**GPU mining is not available.** `doctor` will name your card and say it is not
usable. On this proof-of-work a GPU is slower than a modern CPU anyway.

`KNOWN-LIMITATIONS.md` is the honest list. Please read it before deciding whether
to take part.

## When something goes wrong

1. `.\veltris.exe doctor` — it names most causes.
2. `docs/testnet/Troubleshooting.md`.
3. `.\veltris.exe report` — how to report a problem usefully.

## If you came here to build or operate, not to take part

This page is for participants. You do not need Rust, Cargo, Git, VirtualBox or a
build toolchain for anything above.

- Running a seed or validator: `docs/testnet/Node-Operator-Guide.md`
- Every command and flag: `docs/testnet/CLI-Reference.md`
- Mining in detail: `docs/testnet/Mine-VLTR.md`
- Building from source, contributing, the test suite: the project repository's
  `docs/Build-Windows.md`, `docs/Build-Linux.md` and `CONTRIBUTING.md` — none of
  which ship here, because a participant never needs them.
