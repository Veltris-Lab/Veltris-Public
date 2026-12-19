# Storage V2 72-Hour Certification - Round 2

**Date completed:** 2026-09-22
**Version:** 0.1.37
**Result:** PASS
**Gate:** G-12 / M-18 COMPLETE

## Certification Run

Command:

```text
$env:VELTRIS_DISABLE_CUDA = "1"
.\target\release\soak.exe --phase58 --nodes 6 --miners 3 --tx-rate 8 --duration-hours 72 --seed 64 --report-dir rc-soak-72h-r2
```

Final results:

- Duration: 72.05 hours in one run
- Soak gate: PASS (failed: [])
- Final convergence: true
- Maximum height: 11,564
- Injected faults: 1,151
- Restarts: 1,023 (152 forced)
- Crashes: 0
- Recovery failures: 0
- Consensus/invariant violations: 0
- Truncation violations: 0
- RSS leaks: 0
- Handle leaks: 0
- Storage migrations: 188
- Storage rollbacks: 187
- Lock rejections: 128
- Transactions submitted: 56,315
- Transactions accepted: 17,393
- Transactions rejected: 38,922

## Round 1 and Remediation

The first 72-hour certification attempt completed 73.29 hours but failed the final `no_consensus_divergence` gate. Investigation identified a soak-harness topology weakness: the fleet depended on node 0 as its sole bootstrap path, peer-list gossip was not available, restarted nodes again depended on node 0, and the harness did not perform the intended final topology heal.

The soak harness was changed so every node retains `--boot` while also receiving all other fleet nodes through `--seeds`. This provides redundant recovery paths without changing production consensus rules.

Remediation commit:

`af4bdc6 Give soak nodes redundant seed peers`

Validation after the remediation included the release build, soak unit tests, the full test suite, and shorter Phase58 stress runs before Round 2.

## Certification Decision

Round 2 passed the complete Phase58 Storage V2 certification gate after 72.05 hours under continuous load and injected faults. The run ended converged with zero crashes, zero recovery failures, zero invariant violations, and zero resource-leak detections.

The required 72-hour Storage V2 certification soak is therefore complete. G-12 and M-18 may be closed.

The raw local evidence is retained in `rc-soak-72h-r2/` and intentionally excluded from Git because of its size. This document is the committed certification summary.

Note: the harness output still contains legacy wording stating that v1 remains the default for that phase. Project source changed Storage V2 to the default separately in commit `d535d82`; that legacy harness message does not alter this certification result.
