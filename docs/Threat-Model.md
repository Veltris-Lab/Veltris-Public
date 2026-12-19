# Threat Model

Adversaries Veltris considers, and how they are addressed and tested. The
`attack-sim` harness exercises many of these continuously.

> **Scope note (added later):** the table was written for the earlier prototype
> stack (account-and-nonce transactions, JSON P2P, the HTTP RPC and explorer),
> and its "Tested by" column names that stack's harnesses. It is not a threat
> model of the shipped `veltris-node`.

## Adversaries & mitigations
| Threat | Mitigation | Tested by |
|---|---|---|
| Forged/invalid blocks (bad PoW, wrong difficulty, forged coinbase) | Full block validation on receipt and on load | `attack-sim`, unit + property tests |
| Over-issuance / supply inflation | Supply-cap check; coinbase-amount check | `attack-sim`, consensus tests |
| Transaction replay / overspend / bad signature | Nonce + balance + Ed25519 checks | `attack-sim`, property tests |
| Mempool flooding / spam | Min-fee + count + per-address caps + fee eviction | mempool tests |
| Malicious/oversized P2P messages | Bounded framed reads; parse hardening | `fuzz` (the 14 prototype-era targets M-20 names), `fuzz-smoke`. The shipped `veltris-node` wire decoders (VFP1, VBP1, VTP1) are covered by the separate shipped-stack targets `vfp1_frame`, `vbp1_frame` and `vtp1_frame` ([Fuzzing](Fuzzing.md)), which have had only short runs |
| Peer misbehavior / eclipse attempts | Misbehavior scoring + temporary bans; multiple seeds | `net-sim` (malicious-peer) |
| Stale/duplicate submissions | Stale-template rejection; inventory loop-guard | `attack-sim`, `net-sim` |
| Network partitions / reorgs | Cumulative-work fork choice; reorg validation | `net-sim` (partition-and-heal), soak |
| Storage corruption / crash mid-write | CRC + atomic commit + tail/interior recovery | Storage v2 fault-injection suite |
| Two writers on one data dir | Single-writer OS lock (v2) | fault-injection + soak |
| Resource exhaustion (memory/handles) | Capped bodies/messages; leak/handle monitoring | `soak`, bench |

## Out of scope / assumptions
- The local machine running the node is trusted (RPC/explorer are unauthenticated
  and local-bound).
- Physical key security and OS-level security are the operator's responsibility.
- No claim of protection against a determined attacker with majority hashpower
  (standard PoW assumption) or against side-channels; **no external audit** has
  been performed.

See [Security-Model](Security-Model.md), [Testing](Testing.md), and
[Fuzzing](Fuzzing.md).
