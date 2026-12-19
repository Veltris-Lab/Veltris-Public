# Signature Domain Separation Decision

Whether Veltris transaction signatures should bind to a network/chain identifier.
**Analysis only — nothing implemented.**

> **Later status (2026-10-02).** This is the Phase 80 analysis of the legacy
> prototype's `Tx::signable_bytes`, kept as written. For that legacy stack its
> findings still hold: nothing was implemented, and its signatures bind no network
> identifier. The shipped economic stack, frozen later (Phase 101), signs a
> different preimage: `sighash` in `src/authorization.rs` (Economic-Consensus-v1
> §4.4), which begins with a versioned, type-specific domain tag
> (`Veltris/sighash/1`) and commits the network's `chain_id`. That is the
> property this document sought, and broadly what Option C proposed. The project
> owner has approved that implementation as satisfying
> [Mainnet-Criteria](Mainnet-Criteria.md) M-06 (2026-10-02). "Current behavior"
> below means the legacy stack at the time of writing.

---

## Verified current behavior

`src/types.rs::Tx::signable_bytes`:

```rust
format!("{}|{}|{}|{}|{}|{}",
        self.from, self.to, self.amount, self.fee, self.nonce, self.timestamp)
.into_bytes()
```

The Ed25519 signature covers exactly these bytes. The transaction id is
SHA-256 over the same preimage (so the id excludes the signature — verified by
`tx_id_is_sha256_of_signable_bytes_and_deterministic` and
`signing_does_not_change_the_id`).

| Field | Bound by the signature? |
|---|---|
| Sender (`from`) | ✅ |
| Recipient (`to`) | ✅ |
| Amount | ✅ |
| Fee | ✅ |
| Nonce | ✅ |
| Timestamp | ✅ |
| **Network / chain id** | ❌ **not bound** |
| **Protocol version** | ❌ not bound |
| **Transaction type** | ❌ not bound (only one type exists; a coinbase is identified by `from == "COINBASE"`, not by a signed type tag) |

Addresses are `SHA-256(public key)` and are **network-independent** — the same
wallet has the identical address on devnet, beta, testnet, and mainnet.

## Risk analysis

### Cross-network replay — the core exposure

Because nothing in the preimage names a network, **a validly signed transaction is
cryptographically valid on every Veltris network.** Whether it can actually be
*applied* on another network requires, additionally:

1. the same address holds sufficient balance there, **and**
2. the tx's nonce equals that account's next expected nonce there, **and**
3. an attacker (or anyone) relays the captured transaction to that network.

Condition (1) is satisfied automatically whenever a user **reuses one wallet
across networks** — which the current tooling makes easy, since `wallet_gen` and
the launcher produce network-agnostic wallets.

| Direction | Practically exploitable today? | Consequence |
|---|---|---|
| devnet → testnet | Yes, if a key is reused | Valueless |
| devnet/testnet → beta | Yes, if a key is reused | Valueless (beta coins are test-only) |
| beta → testnet | Yes, if a key is reused | Valueless |
| **any → mainnet** | **Not today — mainnet does not exist** | **Would move real funds** |
| chain-fork replay (same network, both sides of a fork) | Yes | Intended behavior — a tx should be valid on both sides of a fork; nonces prevent double-application on either |

### Assessment

**Not currently a loss-of-funds vulnerability**, because no network carries value
and mainnet cannot be launched (`--network mainnet` refused). The Phase 78 stop
condition "cross-network replay that could move real funds" is therefore **not
triggered**.

**It becomes a real user-funds risk the moment mainnet exists**, under a realistic
user behavior: a tester who reuses their beta wallet on mainnet, and whose beta
transaction (captured from a public network) is replayed against their mainnet
account at a matching nonce.

Existing mitigations are **network-level, not signature-level**: distinct genesis,
distinct network magic, and cross-network rejection tests
(`tests/cross_network.rs`) stop *blocks and chains* from crossing. They do **not**
stop a raw signed transaction from being submitted to another network's RPC or
gossiped into its mempool.

## Options

### Option A — keep current behavior

**Signable bytes:** unchanged.

- **Compatibility:** total; nothing breaks.
- **Wallet impact:** none. **Transaction format:** unchanged.
- **Beta wallets/transactions:** unaffected.
- **Free before genesis?** N/A (no change).
- **After genesis:** the exposure becomes permanent unless a later hard fork
  invalidates every existing signature.
- **Migration:** none.

### Option B — include the chain identifier

**Signable bytes:**
```
{chain_id}|{from}|{to}|{amount}|{fee}|{nonce}|{timestamp}
```
e.g. `veltris-mainnet|<from>|<to>|...`

- **Compatibility:** **breaks every existing signature.** All beta/testnet
  transactions become unverifiable; any stored chain containing signed
  transactions fails revalidation on load.
- **Wallet impact:** wallets must know their network when signing. **Key material
  and the wallet file format are unchanged** — only the bytes fed to the signer.
- **Transaction format:** **unchanged** — no new field; only the preimage differs.
  Serialization, storage, and RPC shapes stay identical.
- **Beta wallets/transactions:** **wallets keep working** (same keys, same
  addresses); **existing signed transactions and existing beta chain data do not.**
  A **beta genesis reset is required.**
- **Free before genesis?** **Yes for mainnet.** Costly for beta/testnet (reset).
- **After genesis:** a hard fork invalidating all historical signatures — by far
  the most disruptive change available.
- **Migration:** wipe and restart beta; regenerate the beta chain. Wallets and
  balances-from-mining are re-earned, not migrated.

### Option C — structured, versioned domain prefix

**Signable bytes:**
```
VLTR|v1|tx|{chain_id}|{from}|{to}|{amount}|{fee}|{nonce}|{timestamp}
```
A constant tag, a **domain version**, a **message type**, then the chain id.

- **Compatibility:** same breakage as B.
- **Wallet impact:** same as B.
- **Transaction format:** unchanged.
- **Additional benefit over B:** the `v1` component allows the signing domain to be
  revised later **without ambiguity**, and the `tx` component prevents future
  message types (e.g. a governance vote or a pool authorization) from ever being
  confused with a spend. It closes transaction-type confusion *before* a second
  message type exists.
- **Free before genesis?** Yes for mainnet; same beta reset cost as B.
- **After genesis:** identical cost to B.
- **Migration:** identical to B.

## Recommendation

**Option C — a structured, versioned domain prefix — adopted before mainnet
genesis.**

Reasoning:

1. **B and C cost exactly the same** to implement and migrate. Both break existing
   signatures; both require a beta reset. Given identical cost, C's extra
   guarantees are free.
2. **C forecloses two future problems at once**: cross-network replay *and*
   message-type confusion. Today only one message type exists, which is precisely
   why adding a type tag is cheap — there is nothing to be compatible with yet.
3. **The version component makes the domain itself upgradable**, which matters for
   a project that currently has no fork-activation mechanism.
4. **The window is closing.** Pre-mainnet-genesis this is a preimage change plus a
   beta reset. Post-genesis it invalidates every signature ever produced.

**Confidence: Medium-High.** High that domain separation should exist before
mainnet (this is standard practice and the exposure is concrete). Medium on the
exact string format — the delimiter and component ordering deserve review, and
the `|` delimiter is only unambiguous because addresses and numerics cannot
contain `|`. **That property should be asserted by a test** if C is adopted.

## Cost summary

| | Option A | Option B | Option C |
|---|---|---|---|
| Existing signatures valid | ✅ | ❌ | ❌ |
| Wallet **file format** changes | — | ❌ no | ❌ no |
| Wallet keys/addresses change | — | ❌ no | ❌ no |
| Transaction **serialization** changes | — | ❌ no | ❌ no |
| Beta chain data survives | ✅ | ❌ **reset** | ❌ **reset** |
| Free before mainnet genesis | — | ✅ | ✅ |
| Prevents cross-network replay | ❌ | ✅ | ✅ |
| Prevents message-type confusion | ❌ | ❌ | ✅ |
| Signing domain upgradable | ❌ | ❌ | ✅ |

## Decision status

**NOT DECIDED — awaiting explicit approval.**

This change would **invalidate existing beta chain data**, which is a Phase 80 stop
condition. No implementation has been performed. The implementation plan is in
[Pre-Genesis-Implementation-Plans.md](Pre-Genesis-Implementation-Plans.md) and must
not be executed without approval.

> **Later status (2026-10-02):** this decision was never taken for the legacy
> stack, and `Tx::signable_bytes` remains unchanged. The question was settled for
> the shipped economic stack instead, by its chain-id-bound sighash — see the note
> at the top and Mainnet-Criteria M-06.
