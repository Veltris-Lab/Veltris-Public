# Public testnet: integrating the two development lines (2026-10-14)

Two lines of development diverged at `3f4d11b`:

- **remote `main`** (46 commits, 2026-09-28 to 10-05): M-12 networking safeguards,
  M-13 wallet encryption, fuzzing, Linux release and validation work, the
  public-mining release preparation, and the genesis ceremony tooling;
- **the public-testnet readiness line** (2026-10-12 to 10-14): CUDA mining and
  its fixes, the approved public-testnet parameters, release tooling, docs.

This file records how they were combined, under the owner's decisions of
2026-10-14. All useful work from both is kept, and every conflict is listed
below with how it was resolved and why.

## Final public-testnet profile (`src/econ_node/public_testnet.rs`)

| | Value | Source |
|---|---|---|
| Network id / magic / chain id | `veltris-public-testnet-1` / `0x564C5443` (`VLTC`) / = magic | unchanged on both lines |
| Address encoding | `AddressNetwork::PublicTestnet`, prefix **`pvltr`**, version byte 3. Not decodable as private testnet (`tvltr`) or mainnet | owner decision; readiness line |
| Proof of work | VeltrisHash **16 MiB / 524,288 iterations**, the constants `genesis::mainnet_pow_params` uses | owner decision |
| Proof-of-work limit | **2^250** | owner decision |
| Genesis target | **2^248** (about 256 hashes) | owner decision |
| Difficulty adjustment | ASERT, 150 s spacing, 3,600 s half-life | unchanged (consensus) |
| Ports | p2p **29444**, relay **29445**, observe **29446** (bind to loopback) | owner decision |
| Pool port | **29447**, reserved as `DEFAULT_POOL_PORT`; not in `DefaultPorts`, so it is never opened | owner decision; remote line |
| Genesis allocation | **empty**: no premine, no faucet, no creator allocation | both lines |
| Supply | exactly **40,000,000 VLTR** (`MAX_SUPPLY_VLTR`); the final subsidy height reaches the cap exactly | unchanged |
| Genesis | `GenesisSource::Ceremony`: timestamp, nonce and hash **unset** until the ceremony | remote line |
| Seeds | `DEFAULT_SEEDS = None` until operators exist | both lines |
| Launch lock | `LAUNCH_LOCKED = true`: `unavailable_reason` refuses the network by id, whatever launch values a build carries | owner decision; readiness line, re-implemented |
| Wallet | new directories need an explicit `--wallet-encryption none\|passphrase` | remote line (M-13) |

### Genesis rules

A ceremony genesis is the header `height 0, prev 0, merkle 0, timestamp T,
nbits = encode(2^248), nonce N`, hashed with VeltrisHash under the network
magic. `NetworkProfile::genesis_header` accepts it only when all three values
are set, the digest meets the genesis target, and the digest equals the
published lowercase-hex hash. `veltris-ops genesis-grind` finds the first
valid nonce from 0, and `genesis-verify --first` checks a published genesis
through the profile's own genesis and chain construction: no allocation, and
no smaller valid nonce. T must be the announced start of mining.

### The 2^248 trade-off (kept visible on purpose)

The remote line had chosen 2^236 under 2^240 at 256 KiB, so that no early
miner could take the first hours. At the approved 16 MiB proof of work a hash
costs about 8,000 times more, so 2^236 would mean about a day for the first
block on one core. The owner chose 2^248 / 2^250 with the trade-off accepted.
A genesis timestamp equal to the announced start limits the advantage.

## Conflicts and their resolution

| File | Resolution |
|---|---|
| `src/econ_node/public_testnet.rs` (both added) | Remote structure (`Ceremony` genesis, `genesis_header_at`, `grind_genesis`, `DEFAULT_SEEDS`, pool port, wallet flag) with the owner's values: PoW, limit, target, `pvltr`, and the new `LAUNCH_LOCKED`. The difficulty rationale was rewritten for 16 MiB |
| `src/econ_node/profile.rs` | Remote version (generic `Ceremony` genesis, `default_for_init`, wallet policy), plus the unconditional lock in `unavailable_reason`. The readiness line's version carried text-encoding damage (`§` saved as `Â§`), which is not carried over |
| `src/econ_ops_cli.rs` | **Genesis tool: the remote's `genesis-grind` / `genesis-verify` kept; the readiness line's `veltris-ops genesis` dropped.** The remote tool verifies through the profile's genesis and chain construction, refuses allocations, proves the first nonce (`--first`) and refuses anything but lowercase hex, and it has module and CLI tests. The readiness tool's bounded search (`--from` / `--max-tries`) is not needed: the ceremony grinds from 0 and takes seconds at this target. Its CLI test was **ported** to `genesis-verify` (`tests/ops_genesis_cli.rs`) |
| `src/econ_node/tests.rs` | Both test sets kept. The readiness line's 11 public-testnet tests: 3 ported (lock refusal and no directory created; the lock holds with valid launch values and seeds; approved parameters, pool port reservation and the precomputed genesis vector T=1,800,000,000, N=78). 7 covered by the remote ceremony tests. 1 dropped by design: the field-by-field "tampered profile" check, because the ceremony genesis is generic and its hash binds magic, target and PoW |
| `src/mempool.rs` | Both lines fixed the same flaky test the same way; remote comment kept |
| `src/block_template_tests.rs` | Both appended tests; both kept (remote post-subsidy coinbase tests, our `#[cfg(cuda)]` GPU-mined block test) |
| `scripts/package-testnet.sh` (both added) | Remote version (reproducible archive, signing, link and privacy checks), plus bundling of `deploy/public-testnet/` |
| `scripts/package-testnet.ps1` | Remote's curated document list, plus the four user documents (Quickstart, Verifying-Downloads, Seed-Deployment, Seed-Host-Checklist) |
| `deploy/testnet/linux/install-node.sh` | Both options kept: the remote's `--wallet-encryption` and our `--network` / `--config`; `--network` is passed to the remote's `init` call |
| `src/econ_node/mod.rs` (auto-merged) | Duplicate `pub mod public_testnet;` removed |

Tests on the remote line that pinned superseded values were updated, not
removed: `the_public_testnet_is_a_fair_launch_with_no_allocation` (approved
PoW and targets), `the_public_testnet_is_unavailable_until_its_ceremony_and_its_seeds`
and `the_default_network_is_the_public_one_only_once_it_can_run`. The last two
now assert the lock, and check their original rule under a fixture id that the
lock does not cover. The ceremony module and CLI tests pin 2^248 / 2^250.

Follow-on edits: the release workflow uses the remote packager
(`--out-dir`) and passes `--wallet-encryption none` to the smoke install. The
Quickstart, seed docs and seed configs give the wallet choice. The ceremony and
launch docs use `genesis-grind` / `genesis-verify` and `LAUNCH_LOCKED`.
`Genesis-Ceremony.md` and `Network-Identity.md` carry the approved parameters.
