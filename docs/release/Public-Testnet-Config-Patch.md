# Public-testnet configuration patch — APPLIED to the working tree (not committed)

**Status: approved by the owner and applied to the working tree on 2026-10-14;
not yet committed.** The applied files are byte-identical to the reviewed copy.
It does **not** lift the launch lock: seeds and genesis stay unset, and
`profile.rs` still refuses `veltris-public-testnet-1` unconditionally.

## What it changes

| | Before | After (approved 2026-10-14) |
|---|---|---|
| PoW | VeltrisHash 256 KiB / 4,096 iterations ("temporary development") | **16 MiB / 524,288 iterations** — by reference to `veltrishash::DEFAULT_SCRATCHPAD_BYTES` / `DEFAULT_ITERATIONS`, the constants `genesis::mainnet_pow_params()` uses, so the two cannot drift |
| Ports | none | **p2p 29444, relay 29445, observe 29446** |
| Seeds | none | none (set at launch) |
| Genesis | unset | unset (set by the ceremony) |
| Pow limit / genesis target | 2^250 / 2^248 | unchanged |
| Network id, magic, chain id, address prefix | — | unchanged |

Files: `src/econ_node/public_testnet.rs` (constants and profile) and
`src/econ_node/tests.rs` (tests adapted to the cost of the new PoW, plus one new
test pinning the approved values).

## Compatibility analysis

1. **Consensus of existing networks — unaffected.** Only the public-testnet
   profile changes; it has never run, has no chain, and stays locked. The private
   testnet (`veltris-private-testnet-1`) and mainnet profiles are untouched.
2. **Hash cost.** Measured on the development machine (i5-13400F):

   | build | 256 KiB / 4096 | 16 MiB / 2^19 |
   |---|---|---|
   | debug (`cargo test`, CI) | 23.7 ms | 1,739.5 ms |
   | release (users) | 0.4 ms | 62.9 ms |

   - **Tests:** five tests ground for a valid genesis (≈256 hashes each); at the
     new PoW that is ~30 minutes of CI. The patch replaces the search with a
     precomputed genesis (timestamp 1,800,000,000, nonce 78, hash
     `00c2066a…cefe2`), asserted by a new test. Measured on the patched copy in a
     debug build: the 12 public-testnet tests take **18.9 s** (5.6 s before).
   - **Mining rounds.** The node mines in rounds of `max_hashes_per_round` and
     syncs/relays only between them; the default 200,000 would be a 3.5-hour
     round. Already fixed in the working tree (non-protected): `init` sizes the
     round from the network's PoW — 200,000 for development parameters
     (private testnet unchanged), 31 (~2 s) for 16 MiB / 2^19.
   - **Throughput expectations.** CPU: ~16 H/s per core; the whole i5-13400F
     ~67 H/s. GPU (RTX 4060, P1-A/B/C): ~28 H/s at 16 MiB. The genesis target
     (2^248) needs ~256 hashes: about 16 s on one core.
3. **Difficulty.** Unchanged ASERT (150 s target spacing, 1-hour half-life) from
   the 2^248 genesis target. With little hashrate, early blocks come quickly and
   ASERT tightens within hours; the 2^250 limit bounds how easy it can get.
4. **Memory.** 16 MiB per mining thread/context; trivial for any host.
5. **Validation cost for nodes.** Every header costs one 16 MiB / 2^19 hash
   (~63 ms release). Initial sync of N blocks costs ~N × 63 ms of CPU: about 1 h
   of single-core time per ~57,000 blocks (≈ 99 days at 150 s). Acceptable for a
   testnet; worth stating in the release notes.
6. **Ports.** 29444–29446 collide with no other Veltris network (private
   28444–28447, mainnet 30444–30447, legacy 8645–9633), asserted by the new test.

## Verification performed on the patched copy

- Debug build, `cargo test --lib public_testnet`: 12/12 pass in 18.9 s.
- Full CPU-only suite on the patched copy: see the readiness report for the
  result of the run.
- `veltris-ops genesis --timestamp 1800000000 --search` at the patched PoW: see
  the readiness report.

## The patch

```diff
--- a/src/econ_node/public_testnet.rs
+++ b/src/econ_node/public_testnet.rs
@@ -11,11 +11,25 @@
 use crate::utxo::UtxoSet;
 use crate::veltrishash::VeltrisHashParams;
 
-// Temporary development parameters. Not final launch values.
+// Target bounds stay testnet-scale: an easy genesis and limit, which ASERT
+// tightens as hashrate arrives.
 pub const POW_LIMIT: U256 = U256::pow2(250);
 pub const GENESIS_TARGET: U256 = U256::pow2(248);
-pub const SCRATCHPAD_BYTES: usize = 256 * 1024;
-pub const ITERATIONS: u32 = 4096;
+// Proof of work: exactly mainnet's VeltrisHash parameters (16 MiB scratchpad,
+// 2^19 iterations; `genesis::mainnet_pow_params`), so the public testnet runs
+// the algorithm mainnet will run. Approved 2026-10-14.
+pub const SCRATCHPAD_BYTES: usize = crate::veltrishash::DEFAULT_SCRATCHPAD_BYTES;
+pub const ITERATIONS: u32 = crate::veltrishash::DEFAULT_ITERATIONS;
+
+// Default ports, approved 2026-10-14. Distinct from the private testnet
+// (28444-28447) and mainnet (30444-30447).
+/// Headers and block bodies.
+pub const DEFAULT_P2P_PORT: u16 = 29444;
+/// Transaction relay.
+pub const DEFAULT_RELAY_PORT: u16 = 29445;
+/// The read-only operator surface. **Bind to loopback**: there is no
+/// authentication.
+pub const DEFAULT_RPC_PORT: u16 = 29446;
 
 pub const fn pow_params() -> VeltrisHashParams {
     VeltrisHashParams::new(SCRATCHPAD_BYTES, ITERATIONS)
@@ -44,7 +58,12 @@
             hash_hex: None,
         },
         allocations,
-        ports: None,
+        ports: Some(super::profile::DefaultPorts {
+            p2p: DEFAULT_P2P_PORT,
+            relay: DEFAULT_RELAY_PORT,
+            rpc: DEFAULT_RPC_PORT,
+        }),
+        // Set at launch, with the genesis: the profile stays locked until then.
         seeds: None,
     }
 }
--- a/src/econ_node/tests.rs
+++ b/src/econ_node/tests.rs
@@ -4215,6 +4215,56 @@
     assert!(profile.genesis_header().is_err());
 }
 
+/// A valid public-testnet genesis at the approved proof of work (16 MiB, 2^19),
+/// precomputed so these tests hash a few headers instead of grinding: one hash
+/// takes about 1.7 s in a debug build. The first valid nonce searching upward
+/// from 0 at this timestamp.
+const PT_TIMESTAMP: u64 = 1_800_000_000;
+const PT_VALID_NONCE: u64 = 78;
+const PT_VALID_DIGEST: &str = "00c2066a38ea1b4317ea8e49c79eb171cb89de3a51a8466cef8936323e8cefe2";
+
+#[test]
+fn public_testnet_runs_mainnet_pow_on_its_own_ports() {
+    use super::public_testnet;
+
+    let p = public_testnet::pow_params();
+    let m = crate::genesis::mainnet_pow_params();
+    assert_eq!(
+        (p.scratchpad_bytes, p.iterations),
+        (m.scratchpad_bytes, m.iterations)
+    );
+    assert_eq!(
+        (p.scratchpad_bytes, p.iterations),
+        (16 * 1024 * 1024, 1 << 19)
+    );
+
+    let ports = public_testnet::profile()
+        .ports
+        .expect("public-testnet ports are set");
+    assert_eq!((ports.p2p, ports.relay, ports.rpc), (29444, 29445, 29446));
+    for other in [super::testnet::profile(), super::mainnet::profile()] {
+        let o = other.ports.expect("ports");
+        for port in [ports.p2p, ports.relay, ports.rpc] {
+            assert!(
+                ![o.p2p, o.relay, o.rpc].contains(&port),
+                "{port} collides with {}",
+                other.id
+            );
+        }
+    }
+
+    // The precomputed genesis is what the profile's own hash produces.
+    let (_, digest) = public_testnet::genesis_candidate(PT_TIMESTAMP, PT_VALID_NONCE);
+    assert_eq!(hex::encode(digest), PT_VALID_DIGEST);
+    assert!(public_testnet::genesis_candidate_meets_target(
+        PT_TIMESTAMP,
+        PT_VALID_NONCE
+    ));
+
+    // Configuration alone never unlocks it.
+    assert!(!public_testnet::profile().is_available());
+}
+
 #[test]
 fn public_testnet_genesis_candidate_is_deterministic() {
     use super::public_testnet;
@@ -4238,8 +4288,9 @@
     use super::public_testnet;
     use crate::frozen_chain::{FrozenChain, GenesisSpec};
 
-    for nonce in 0..16u64 {
-        let timestamp = 1_800_000_000;
+    // Two candidates that fail and one that passes, so both outcomes are compared.
+    for nonce in [0u64, 1, PT_VALID_NONCE] {
+        let timestamp = PT_TIMESTAMP;
         let (header, _) = public_testnet::genesis_candidate(timestamp, nonce);
 
         let spec = GenesisSpec::from_header(
@@ -4316,9 +4367,7 @@
 
     let timestamp = 1_800_000_000;
 
-    let nonce = (0..10_000u64)
-        .find(|&n| public_testnet::genesis_candidate_meets_target(timestamp, n))
-        .expect("expected a valid development genesis candidate");
+    let nonce = PT_VALID_NONCE;
 
     let (header, digest) = public_testnet::genesis_candidate(timestamp, nonce);
 
@@ -4337,9 +4386,7 @@
 
     let timestamp = 1_800_000_000;
 
-    let nonce = (0..10_000u64)
-        .find(|&n| public_testnet::genesis_candidate_meets_target(timestamp, n))
-        .expect("expected a valid development genesis candidate");
+    let nonce = PT_VALID_NONCE;
 
     let (expected_header, digest) = public_testnet::genesis_candidate(timestamp, nonce);
 
@@ -4367,9 +4414,7 @@
     use crate::genesis::Placeholder;
 
     let timestamp = 1_800_000_000;
-    let nonce = (0..10_000u64)
-        .find(|&n| public_testnet::genesis_candidate_meets_target(timestamp, n))
-        .expect("expected valid development genesis");
+    let nonce = PT_VALID_NONCE;
 
     let (_, digest) = public_testnet::genesis_candidate(timestamp, nonce);
 
```
