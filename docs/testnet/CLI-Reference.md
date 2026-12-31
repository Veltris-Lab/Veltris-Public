# CLI reference

**Phase 126, milestone 6. GENERATED -- do not edit.**

Produced by `scripts/verify-docs.ps1 -Update`, which runs `--help` against the
built binaries and pastes what they say. `scripts/verify-docs.ps1` fails if this
file and the binaries disagree, so a renamed flag breaks the build rather than
misleading an operator.

Every block below is `<!-- label: output -->` -- real text from a real run.

Build: `0.1.37`.

---

## `veltris-node`

<!-- label: output -->
```
veltris-node — Veltris private economic testnet

USAGE:
    veltris-node <COMMAND> [--dir <PATH>] [OPTIONS]

COMMANDS:
    init      Prepare a data directory: config, wallet, key. A new directory
              needs --wallet-encryption. Safe to re-run.
    start     Run the node: serve peers, sync, optionally mine.
    status    Print the node's state and exit.
    check     Validate node.toml and report problems, without starting.
    verify-chain
              Deeply verify the chain in this data directory and exit, without
              starting. Checks every persisted block body -- record CRC, the
              header and body decode, the Merkle binding, and that each record's
              key equals the recomputed proof-of-work hash -- and then replays
              the economic branch from genesis and requires it to reproduce the
              persisted UTXO state and issuance. Opening a chain does NOT do
              either of these: a chain can open and report a correct height and
              tip with no body ever validated. Read-only; writes nothing and
              takes the chain only as a reader. Needs the node stopped.
    export-static
              Write a publishable snapshot of this chain: --out <DIR>, and
              optionally --recent <N> blocks (default 25). Produces
              index.html and chain.json. The page is self-contained with no
              scripts and no external requests, and neither file carries a
              wallet, an address, a peer, a port or a path on this computer,
              so publishing them to a static host exposes nothing of it.
              Both say plainly that they are a snapshot and when it was
              taken. Read-only; needs the node stopped.
    genesis   Print this network's genesis and allocation, and exit.
    address   Print the node wallet's payout address, and exit.
    send      Pay from the running node's wallet: --to <ADDRESS> --amount <VLTR>.
    tx        What became of one transaction: --txid <64 hex>. Reports
              confirmed (with height and depth), in this node's mempool, or
              not found by this node. Needs the node running, and refuses
              rather than guessing if the node has no transaction index.
    wallet verify-backup
              Check a wallet BACKUP file: --file <path>. Says whether it
              opens and prints the addresses it controls, so you can compare
              them with `address`. Opens nothing else -- not your live
              wallet, not the chain -- and takes no lock. A Veltris wallet
              has no seed phrase: the file is the only copy, so this is the
              whole of recovery.
    wallet encrypt
              Encrypt an existing plaintext wallet (the node must be
              stopped). Writes a PLAINTEXT backup first, which you must
              acknowledge; then sets [wallet] encryption = "passphrase".
              Finishes an interrupted migration. Nothing else migrates.
    wallet decrypt
              Write an encrypted wallet back as PLAINTEXT (node stopped).
              Set [wallet] encryption = "none" in node.toml first; needs
              --write-plaintext. Keeps the encrypted original as
              wallet.vwlt.encrypted-backup-<UTC>. Never edits node.toml.
    version   Print the build version, and exit.

OPTIONS:
    --dir <PATH>      Data directory (default: veltris-testnet)
    --wallet-encryption <none|passphrase>
                      With `init`: how a new directory's wallet is stored.
                      Required for a new directory; there is no default.
                      `none` is a plaintext wallet. `passphrase` creates it
                      encrypted, from a passphrase given as below.
                      Never takes a passphrase itself.
    --passphrase-fd <N>
                      With `init`, `start`, `status` or `address` on an
                      encrypted wallet: read the passphrase from inherited
                      descriptor N (0 = stdin) to end of file. Never the
                      passphrase itself. NOT AVAILABLE ON WINDOWS, which
                      refuses it: use the credential file there. Without it:
                      a file named `veltris-wallet-passphrase` in the
                      directory named by $CREDENTIALS_DIRECTORY (a systemd
                      credential on Linux; the variable is read on every
                      platform), else a no-echo prompt when stdin is a
                      terminal, else refused. Refused for a plaintext wallet.
    --plaintext-backup <PATH>
                      With `wallet encrypt`: write the plaintext backup here
                      (a new file) instead of
                      wallet.vwlt.plaintext-backup-<UTC> beside the wallet.
    --acknowledge-plaintext-backup
                      With `wallet encrypt` when stdin is not a terminal:
                      acknowledge the plaintext backup. At a terminal you
                      type `write plaintext backup` instead.
    --observe         With `init`: switch the read-only operator surface on in
                      the config this run writes (/health /status /metrics,
                      bound to 127.0.0.1). The default stays off. Without it
                      `status` cannot verify a running node and reports
                      neither peers nor synchronization state. Carries no
                      address, balance or key.
    --write-plaintext With `wallet decrypt`: required, in every mode, to write
                      the wallet's keys unencrypted. At a terminal you also
                      type `write plaintext wallet`.
    --network <ID>    With `init` or `genesis`: the network. Default: the
                      public testnet (veltris-public-testnet-1) once this
                      build carries its genesis and seeds, until then
                      veltris-private-testnet-1. Other commands read it
                      from node.toml.
    --peer <ADDR>     Add a block/header peer (repeatable). Overrides the file.
    --relay-peer <A>  Add a transaction-relay peer (repeatable). Needed only
                      when a peer runs relay on a non-default port.
    --mine            Mine while running.
    --no-mine         Do not mine, whatever the config says.
    --blocks <N>      With `start`: stop after N blocks (0 = run until stopped).
    --no-hardening    Widen the connection bounds (they are never removed).
    --to <ADDRESS>    With `send`: the destination address.
    --amount <VLTR>   With `send`: the amount, at most 8 decimal places.
    --fee <VLTR>      With `send`: an explicit fee (default: the minimum relay
                      fee for the exact size; at most 1 VLTR).
    --wait <SECS>     With `send`: how long to wait for the node's answer
                      (default 30; 0 = queue and return).
    -h, --help        This text.
    -V, --version     The build version.

`start` output obeys `log_level` in node.toml — error, warn, info (default), or
debug. Every other command prints what it was asked for, whatever the level:
they are questions, not logs.

`send` needs the node to be running: it queues a request in the data
directory, and the node — the only process that holds the wallet — plans,
signs, and submits it. Run it as the account that runs the node. Exit status:
0 submitted, 1 refused or error, 2 still queued when --wait ran out.
```

## `veltris-ops`

<!-- label: output -->
```
veltris-ops — operational validation for the Veltris private economic testnet

USAGE:
    veltris-ops <COMMAND> [OPTIONS]

COMMANDS:
    cluster   Launch a local cluster and run the standard validation pass.
    soak      Drive a cluster for a while under load, verifying as it goes.
    bench     Run the repeatable benchmarks and print the measurements.
    faults    Inject every failure and report what recovered.
    metrics   Print one resource sample and say where the numbers come from.
    multihost Validate a fleet described by an inventory, and record what it saw.
    node      Run one node as a worker process (used by `cluster --processes`).
    genesis-grind  Grind the public testnet's genesis for a launch timestamp.
    genesis-verify Check a public testnet genesis: timestamp, nonce and hash.
    version   Print the build version, and exit.

COMMON OPTIONS:
    --root <PATH>       Where data directories go (default: a fresh temp dir)
    -h, --help          This text.
    -V, --version       The build version.

cluster:
    --nodes <N>         How many nodes (default: 3). `--nodes all` runs 2, 3, 5.
    --processes         Use real child processes instead of in-process nodes.
    --secs <N>          With --processes: the children's lifetime ceiling (180).
    --blocks <N>        With --processes: blocks the seed mines (default 3).
    --star              With --processes: wire the followers to node 0 only.
                        The default is a full mesh — the shape that exposed
                        finding F-1. See docs/testnet/Operational-Correctness.md.

soak:
    --nodes <N>         How many nodes (default: 3)
    --secs <N>          How long to run (default: 60)
    --no-mine           Do not mine.
    --no-tx             Do not generate transactions.
    --verify-secs <N>   Verify every N seconds (default: 10)
    --restart-secs <N>  Restart a node every N seconds (0 disables; default: 30)
    --sample-secs <N>   Sample memory and CPU every N seconds (default: 5)
    --max-blocks <N>    Stop mining after N blocks (0 = no limit)
    --no-hardening      Widen the connection bounds (they are never removed).
    --log <PATH>        Also write the log here.
    --csv <PATH>        Write one metrics row per sample here.

bench:
    --iterations <N>    Samples per benchmark (default: 20)
    --blocks <N>        Fixture chain height (default: 20)
    --csv <PATH>        Write the measurements here as CSV.
    --scaling           Sweep the input sizes instead: the paths Phase 120
                        measured as super-linear. See
                        docs/performance/Performance-Optimization.md.

faults:
    --only <NAME>       Inject one fault. Names: unexpected-termination,
                        interrupted-synchronization, peer-disconnect,
                        repeated-reconnect, configuration-error, corrupted-index.

multihost:
    --inventory <PATH>  The fleet to validate (required, unless generating one)
    --generate-inventory  Write a single-host example inventory and exit.
                        With --dir, points it at that data directory.
    --scenario <NAME>   Run only this scenario (repeatable). Names:
                        reachability, health, identity, build-uniformity,
                        peer-topology, convergence, chain-progress,
                        restart-recovery, peer-loss-and-catch-up.
                        Opt-in, run only when named: tx-relay -- asks the
                        `faucet` host for ONE payout and checks every other
                        host's relay listener holds that transaction.
                        Opt-in: clean-join -- starts a node HERE, in a new
                        directory, whose only peer is [join].peer, and checks
                        it reaches the established chain from genesis.
    --start-local       Start any host that has a `dir` and is not answering,
                        and stop it again afterwards. Without this the harness
                        only attaches, and the scenarios needing process
                        control are reported as skipped rather than passed.
    --allow-control     Let restart-recovery and peer-loss-and-catch-up stop
                        and start hosts that have `control` in the inventory
                        (ssh to the host, then sudo -n systemctl on its unit).
                        Without it no remote command is ever run.
    --target <NAME>     The host those two scenarios act on (repeatable, in
                        order). Refused unless it can be stopped and started.
    --seed-list <PATH>  clean-join configures its clean node with ONLY this
                        published seed list (seeds and relay_peers verbatim,
                        no peers, default ports) instead of [join].peer, and
                        also requires it to serve one faucet transaction
                        through relay. [join].peer must be a listed seed.
    --join-bind <IP>    Where that clean node listens (default 127.0.0.2).
    --json <PATH>       Write the whole run as JSON.
    --csv <PATH>        Write one row per host per scenario.

    It reaches every host through the read-only operator surface, so without
    --allow-control it can never spend or stop anything it did not start. With
    it, every stop and start is recorded in the report, and a host it stopped
    is started again before the run ends, even when a scenario fails. Memory
    and CPU are recorded only for hosts it started; for the rest they are null,
    not zero.

    `reachability` and `health` are separate on purpose: a host that answers and
    reports itself unavailable passes the first and fails the second, because a
    node that cannot be reached and a node that cannot read its own state need
    different things looked at. Every record carries which it was.

genesis-grind / genesis-verify (the public genesis ceremony,
docs/release/Genesis-Ceremony.md):
    --network <ID>      Required: veltris-public-testnet-1, the only network
                        whose genesis comes from the ceremony. Every other
                        network is refused.
    --timestamp <UNIX>  Required: the genesis timestamp, in Unix seconds — the
                        announced start of mining.
    --nonce <N>         genesis-verify: the nonce to check.
    --hash <HEX>        genesis-verify: the genesis hash to check (64 lowercase
                        hex digits).
    --first             genesis-verify: also check that no smaller nonce meets
                        the target, i.e. that the nonce is the one grinding
                        from zero finds. Costs as much as grinding.
    --ceremony-authorization <PATH>
                        genesis-grind: an operator authorization record. Required
                        for veltris-mainnet and refused without one, before any
                        hashing. The flag only locates the record; its contents
                        authorize, and must name this exact network and
                        timestamp plus two different people. See
                        docs/release/Mainnet-Ceremony-Authorization-Boundary.md.

    genesis-grind searches nonces from 0 with the network's own target and
    VeltrisHash parameters, accepts its result only after genesis-verify's
    check passes, and prints the transcript. Running either during
    development is not the ceremony and pins nothing: a genesis enters the
    node only through a reviewed change to its network profile.
    Exit status: 0 valid, 2 invalid (the reason is printed), 1 usage error.

node (worker):
    --dir <PATH>        Data directory (required)
    --p2p-port <N>      Header + body port (0 = OS-assigned)
    --relay-port <N>    Transaction-relay port (0 = OS-assigned)
    --peer <ADDR>       Header + body peer (repeatable)
    --seed <ADDR>       Transaction-relay peer (repeatable)
    --mine              Mine while running.
    --run-secs <N>      Stop after N seconds (0 = until asked)
    --blocks <N>        Stop after mining N blocks (0 = no limit)
    --no-hardening      Widen the connection bounds.
```

## `veltris-faucet`

<!-- label: output -->
```
veltris-faucet — hand out coins on the Veltris private testnet

USAGE:
    veltris-faucet <COMMAND> [--dir <PATH>]

COMMANDS:
    init      Write faucet.toml next to an initialized node directory.
    check     Validate faucet.toml and the key file, without starting.
    serve     Run the faucet: node, relay listener, and HTTP front door.
    report    Summarize the audit trail: who asked, what was refused, and why.
    version   Print the build version, and exit.

OPTIONS:
    --dir <PATH>    The data directory (default: ./veltris-faucet)
    --window <SECS> With `report`: how far back to look (default 86400, 0 = all)
    --passphrase-fd <N>
                    With `serve` on an encrypted node wallet: read the wallet
                    passphrase from inherited descriptor N (0 = stdin). Never
                    the passphrase itself. NOT AVAILABLE ON WINDOWS, which
                    refuses it: use the credential file there. Without it: a
                    file named `veltris-wallet-passphrase` in the directory
                    named by $CREDENTIALS_DIRECTORY (a systemd credential on
                    Linux; the variable is read on every platform), else a
                    no-echo prompt when stdin is a terminal, else refused.
                    Refused for a plaintext wallet.
    -h, --help      This text.
    -V, --version   The build version.

The faucet is a full node. Prepare its directory with `veltris-node init
--wallet-encryption none|passphrase` first (an explicit choice; there is no
default), add at least one peer to node.toml, then `veltris-faucet init`.

To stop payouts without stopping the faucet, create the file faucet.disabled
in the data directory. The read routes keep answering and refusals are still
recorded; delete the file to resume.
```

---

## Related

- [Node-Operator-Guide.md](Node-Operator-Guide.md) -- running one node
- [Deployment-Guide.md](Deployment-Guide.md) -- install, service, upgrade, rollback
- [Troubleshooting.md](Troubleshooting.md) -- when one of these commands says no
- [Runbooks.md](Runbooks.md) -- incident procedures built from these commands
- [Multi-Host-Validation.md](Multi-Host-Validation.md) -- `veltris-ops multihost` in depth
