# M-20: the qualifying fuzz run, 2027-01-01

M-20 asks for seven days of fuzzing. This records the run that provides it, what
it covers, and what it does not.

## The run

Workflow `m20-fuzz-week.yml`, run
[53078924441](https://github.com/Veltris-Lab/Veltris-Public/actions/runs/53078924441),
dispatched 2027-01-01T02:56:28Z and finished 2027-01-01T14:06:20Z — 11 h 10 m of
wall clock for a CPU-week, because the shards run in parallel on hosted runners.

The run finished `success` with **48 jobs, all of them green**: one `plan`, the
46 fuzz shards, and one `accounting`. Those figures are read back from the
Actions API, not from the job log.

`09df4f2` is not on `main`. It is an ancestor of `b63f143`, published as the
branch `correction/sd644-own-cost-2026-12-31`, so anyone can fetch the exact
commit that was fuzzed:

```
git fetch origin correction/sd644-own-cost-2026-12-31
git show 09df4f258aeb4cfa14fdffba6a4f9a7ec69f1475
```

Its accounting artifact, `m20-accounting` / `M-20-RUN-ACCOUNTING.txt`, expires
from Actions on **2027-04-01**, so it is preserved in this repository as
[`evidence/M-20-RUN-ACCOUNTING-53078924441.txt`](evidence/M-20-RUN-ACCOUNTING-53078924441.txt)
— 1,105 bytes, `sha256:40e77bd6daff51205fa18ceac7343f63af96f3242af60f35e7585159f3c6a7d9`,
byte-for-byte as CI produced it. It says:

```
commit            09df4f258aeb4cfa14fdffba6a4f9a7ec69f1475
run               53078924441
shards expected   46
shards reporting  46
budget planned    607200 CPU-seconds
budget requested  607200 CPU-seconds by reporting shards
budget MEASURED   613336 CPU-seconds actually spent fuzzing
CPU-week          604800 CPU-seconds
executions        17943222179
shards crashing   0
shards w/ harness fault 0 (disk or memory exhausted: NOT a finding)
shards not green  0
verdict           PASS
```

46 shards: 23 fuzz targets, two shards each, 13,200 seconds per shard. The
measured figure is the time shards actually spent fuzzing, not the time they
were asked to spend — a shard that stopped early counts only the seconds it
ran, and a missing shard counts as not covered. 613,336 measured against a
604,800-second CPU-week, with nothing missing.

## The 23 targets

`block_json`, `block_validate`, `chain_json`, `econ_body`, `econ_tx`,
`explorer_decode`, `index_recovery`, `merkle_proof`, `mining_template`,
`node_toml`, `p2p_message`, `pool_share`, `rpc_route`, `seed_list`,
`send_request`, `tx_json`, `tx_verify`, `vbp1_frame`, `veltrishash_input`,
`vfp1_frame`, `vtp1_frame`, `vwlt_wallet`, `wallet_json`.

## What it does not establish

- **It covers the fuzz targets present at `09df4f2`, and nothing else.** Code
  written after that commit is not in it — see the next section for the
  participant-signing code specifically.
- **It is not a human security review and does not satisfy M-11.** Eighteen
  billion executions that found nothing are eighteen billion executions that
  found nothing. They are not a person reading the code.
- A harness fault — an exhausted runner — is not a defect in Veltris, and this
  run had none. Had it had any, the run would have failed, because fuzzing that
  did not happen has not happened.
- No crash, no harness fault and no non-green shard is a statement about these
  targets at this commit. It is not a statement that the software is free of
  defects, and this cycle found four in code these targets do not reach.

## The participant-signing code is outside this run

The tested scope and the participant-spending work are different things, and
the difference is stated exactly rather than in passing.

At `09df4f2` the tree already held `src/win_sign_ipc.rs`,
`src/win_sign_ipc_tests.rs` and `src/econ_node/send_tests.rs`. The M-14
participant-spending work on `m14/participant-spending-2027-01-01` (head
`bfbeacb`) adds three files that were **not in the fuzzed tree**:

- `src/econ_node/send_attribution.rs`
- `src/econ_node/send_boundary.rs`
- `src/econ_node/send_confirm.rs`

And `fuzz/` is **byte-identical** between `09df4f2` and `bfbeacb` — the same 23
targets, and `send_request.rs` is the same blob `d59c116` in both. The M-14 work
therefore added no fuzz coverage at all, and the spending boundary it introduces
has had **zero fuzzing**. The `send_request` target fuzzes the request *format*;
it does not reach the code that decides whether a transfer is authorized.

Participant spending is disabled in shipped builds
(`PARTICIPANT_SIGNING_ACCEPTED = false`). This run is not evidence toward
enabling it, and it is not offered as any.

## Where the rest of the run's output is

Each of the 46 shards uploaded its corpus as a separate artifact
(`m20-<target>-<shard>`). Those 46 artifacts and the accounting artifact all
expire from Actions on **2027-04-01**. The accounting receipt — the one file the
criterion's "published run" turns on — is preserved in this repository at the
path above and no longer depends on Actions retention. The per-target corpora
are not preserved here; they are reproducible by re-running the workflow and are
not part of the claim.
