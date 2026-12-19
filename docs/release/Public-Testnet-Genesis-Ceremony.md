# Public-testnet genesis ceremony and verification

How the genesis of `veltris-public-testnet-1` is produced, witnessed, independently
reproduced and published. The genesis is the first block: every node must agree on
it exactly, so it is fixed in the release binary, and anyone can recompute it.

## The rule that makes it reproducible

The genesis header is fully determined except for its timestamp and nonce:
height 0, all-zero previous hash and merkle root, `nbits = 0x20010000`
(target 2^248), network magic `0x564C5443`, and the approved proof of work
(VeltrisHash, 16 MiB / 524,288 iterations).

- The **timestamp** is chosen and announced in advance.
- The **nonce** is not chosen: it is the **first nonce, counting up from 0,** whose
  genesis hash meets the target. Nobody can steer the hash by trying many
  nonces and picking one, and every verifier finds the same answer.

At the approved PoW this takes about 256 candidate hashes: roughly 16 seconds on
one core in a release build.

## Roles

| Role | Who | Does |
|---|---|---|
| Coordinator | the project owner | announces the timestamp, runs the search, makes the launch commit |
| Witness | a second person, live | watches the coordinator's run and reruns it on their own machine |
| Independent verifier | someone outside the project, ≥ 1 | builds from source on a different OS and verifies the result |

## Before the ceremony

1. The configuration patch (docs/release/Public-Testnet-Config-Patch.md) is
   reviewed and committed; CI is green on that commit.
2. The seed hosts are running and their IPv4 addresses are known.
3. The **timestamp** is announced: Unix seconds, a few minutes before the seeds
   will start, e.g. the planned launch time. Not in the future at launch (blocks
   must be later than the genesis), and not far in the past (difficulty starts
   from the genesis time).

## The ceremony

Everyone uses the same commit (the one from step 1), built with
`scripts/build-release.*`.

**Coordinator** — search, with the witness watching:

```bash
./veltris-ops genesis-grind --network veltris-public-testnet-1 --timestamp <T>
```

It grinds from nonce 0, verifies the result through the profile's own genesis
and chain construction, prints the network, magic, target, PoW, `nonce`,
`hash` and `header`, and exits 0. Record all of it.

**Witness** — rerun the same command on their own machine; the output must be
identical.

**Independent verifier** — on a different OS (e.g. Linux if the coordinator used
Windows), build from source at the same commit and verify:

```bash
./veltris-ops genesis-verify --network veltris-public-testnet-1 --timestamp <T> \
    --nonce <N> --hash <genesis hash> --first
```

Exit 0 with `VALID` and `first nonce  yes` is a pass: the genesis builds, meets
its target, matches the published hash, has no allocation, and no smaller nonce
meets the target.

## The launch commit

Made by the coordinator after all three agree, in one reviewed commit:

- `src/econ_node/public_testnet.rs`: `GENESIS_TIMESTAMP = Placeholder::Set(T)`,
  `GENESIS_NONCE = Placeholder::Set(N)`, `GENESIS_HASH_HEX = Some("<genesis hash>")`,
  `DEFAULT_SEEDS = Some(&["<ip1>", ...])`, and `LAUNCH_LOCKED = false` (the
  network then becomes available because every launch value is set);
- the tests that assert the lock is replaced by a test that the published
  genesis validates and the profile is available;
- `docs/launch/public-testnet-genesis-record.json`: the filled-in record (from
  `docs/launch/public-testnet-genesis-record-template.json`).

After it builds, `veltris-node version` must print the published genesis hash,
and `veltris-node init --network veltris-public-testnet-1` must succeed.

## Publication

The release notes, the GitHub Release, and the announcement all state: the
timestamp, the nonce, the genesis hash, the commit, and how to verify it
(the one `veltris-ops genesis-verify ... --first` command above).
