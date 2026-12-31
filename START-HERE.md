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

`veltris` runs in a terminal and shows you a menu. If you have never opened a
terminal, here is the whole of it.

**Windows.** Open this folder in File Explorer. Click the address bar at the top
(the strip showing the folder name), type `powershell`, and press Enter. A black
or blue window opens, already in this folder. Then type this and press Enter:

```powershell
.\veltris.exe
```

**Linux or macOS.** Right-click inside the folder and choose "Open in Terminal"
(the wording varies), then type `./veltris` and press Enter.

A numbered menu appears. Type the number you want and press Enter — start with
**1**. Choose **0** to leave.

> Double-clicking `veltris.exe` also opens the menu, but if anything goes wrong
> the window closes before you can read why, so the first time is worth doing
> the way above.

Everything in the menu is also a command, if you prefer typing them —
`.\veltris.exe help` lists them. The menu and the commands do the same things.

## 3. Set yourself up

Choose **1** in the menu, or run:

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

Choose **7** in the menu, or run:

```powershell
.\veltris.exe doctor
```

It reports your node version, network, ports, peers and GPU. Warnings are normal
on a first run — in particular it will tell you that **no peers are configured and
this release carries no seed list**, which is true: somebody already on the
network has to give you an address before your node can synchronize.

## 5. Run the node

Choose **2** in the menu (or **3** to mine at the same time), or run:

```powershell
.\veltris.exe start
```

Add `--mine` to mine on one CPU core. **Ctrl-C stops the node** — that runs its
own clean shutdown, and starting again picks up where it left off. That is the
only way to stop it: nothing here will kill the process for you, because a node
ended from outside has to recover on its next start.

> **Mine only once you have a peer.** A node with nobody to talk to still mines,
> and fast: measured on 2026-12-31, a fresh node produced eight blocks in forty
> seconds and showed a balance to match. **None of it is real.** It is a private
> chain of your own, built on the same genesis as everyone else's, and the first
> time you connect to the network your node will discard it and take the longer
> chain instead. The coins go with it. Get a peer address first (step 4 says what
> to ask for), check that `status` reports `peers 1 connected` and `sync`
> something other than "no peer is connected", and mine after that.

The node keeps that window. To look at it while it runs, open a second terminal
the same way as in step 2, and choose **4** in its menu, or run:

```powershell
.\veltris.exe status
```

That shows what the node is actually doing: height, tip, peers, whether it is
synchronizing, your balance and whether mining is on. It reads this from the node
itself, so a different program sitting on the same port is never reported as a
healthy Veltris node.

It does not show a hashrate. The node counts the nonces it has tried and reports
the running total on its own read-only status page, which `setup` switches on
for you:

```powershell
curl.exe http://127.0.0.1:29446/status
```

`hashes_attempted` is that total since the node started. Nothing turns it into a
rate for you yet; divide by `uptime_secs` if you want one. That page is bound to
this computer only, is read-only, and carries no address, balance or key.

## 6. Back up the wallet

Choose **9** in the menu, or run:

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

Choose **10** in the menu, which says the same as this:

1. `.\veltris.exe doctor` — it names most causes.
2. Start the node again. One that stopped badly repairs itself on its next start.
3. "Already in use" or "locked" means another node still holds the folder. Find
   the window it is running in and press Ctrl-C there.
4. `docs/testnet/Troubleshooting.md`.
5. `.\veltris.exe report` — how to report a problem usefully.

Running setup again never replaces a wallet that is already there, so it is
always safe to retry.

## If you came here to build or operate, not to take part

This page is for participants. You do not need Rust, Cargo, Git, VirtualBox or a
build toolchain for anything above.

- Running a seed or validator: `docs/testnet/Node-Operator-Guide.md`
- Every command and flag: `docs/testnet/CLI-Reference.md`
- Mining in detail: `docs/testnet/Mine-VLTR.md`
- Building from source, contributing, the test suite: the project repository's
  `docs/Build-Windows.md`, `docs/Build-Linux.md` and `CONTRIBUTING.md` — none of
  which ship here, because a participant never needs them.
