# Deterministic Wallet Core — Phase 115

The native economic wallet for the frozen UTXO chain, in
[`src/econ_wallet.rs`](../../src/econ_wallet.rs) (state, selection, construction,
signing, submission), [`src/econ_wallet_store.rs`](../../src/econ_wallet_store.rs)
(key material + persistence), and [`src/econ_address.rs`](../../src/econ_address.rs)
(address encoding).

**The wallet is not consensus and contains no transaction validator.** It observes
the authoritative chain and mempool, decides which coins it owns, builds candidate
transactions, and hands them to [`Mempool::admit`] — the same admission path every
relayed transaction takes. It is deliberately named `econ_*` because
[`src/wallet.rs`](../../src/wallet.rs) is the **legacy** account/nonce wallet of the
incompatible legacy stack, which this phase does not touch.

## Separation from consensus

Every rule the wallet could get wrong belongs to code it calls, not code it
contains:

| concern | reused, never re-implemented |
|---|---|
| ownership (`pkh`) | `authorization::pubkey_hash` |
| sighash | `authorization::sighash` + `TxSighashCache` |
| signature verification | `authorization::verify_input_authorization` |
| transaction bytes, `txid`, `wtxid` | `block_body::Transaction` |
| coin model | `utxo::{Utxo, OutPoint, UtxoSet}` |
| coinbase maturity | `econ_block::COINBASE_MATURITY` |
| dust floor | `utxo::MIN_OUTPUT_STARDUST` |
| fees, double-spends, policy | `econ_mempool::Mempool::admit` |
| active state | `EconomicChain::{utxo_set, economic_tip, body_by_hash}` |

The wallet defines **no** signature format, serialization, identifier, or validity
judgement of its own. After signing it re-runs the frozen verifier over its own
work, so a transaction leaving the wallet has already been accepted by the code
that will judge it.

## Key model

- **Keys** are Ed25519, generated from the OS CSPRNG (`SigningKey::generate(OsRng)`)
  or imported as 32 raw bytes. Every 32-byte string is a valid Ed25519 seed, so the
  wallet does not invent a stricter validity rule than the signature scheme has.
- **The key identifier is the consensus `pkh`**, `BLAKE3("Veltris/pkh/1" ‖ pubkey)`
  — deterministic, collision-resistant, and identical to what an output locks to. No
  second identifier exists.
- **Three capabilities**, ordered so a later import can never downgrade an earlier
  one: `Spendable` (private key held) > `WatchOnlyPubkey` (spends can be planned,
  not signed) > `WatchOnlyAddress` (ownership detection only — an address reveals no
  public key, and the public key must be revealed at spend time).
- **No HD derivation and no seed phrases.** A correct flat keyring beats an invented
  derivation scheme; BIP32/39-style derivation needs a chosen standard and dependency
  and is deferred.
- **Secret hygiene**: `SecretKey` zeroizes on drop (`zeroize`), its `Debug` is a
  fixed redaction, `WalletKey`/`Keyring`/`WalletDocument` print counts and public
  identities only, the file buffer is zeroized after parsing, and no error variant
  can carry key bytes. A property test renders the wallet, its keyring, its plans,
  its transactions, and four error values and asserts the private key appears
  neither as hex nor as raw bytes.

## Address format

**Wallet-layer encoding only — not consensus.** Consensus locks to a 32-byte `pkh`
and knows nothing about text; changing this format could never fork the chain.

```text
<hrp> "1" <base32( version(1) ‖ pkh(32) ‖ checksum(4) )>
```

- **`hrp`**: `vltr` (mainnet), `tvltr` (testnet), `dvltr` (devnet). The separator `1`
  is not in the data alphabet, so the prefix is unambiguous.
- **`version`**: `0x00` = P2PKH-Ed25519, the only output type consensus can
  authorize. Any other value is rejected.
- **`pkh`**: the exact 32 bytes an output locks to — decoding reproduces them
  byte-for-byte.
- **`checksum`**: first 4 bytes of `BLAKE3("Veltris/wallet-address/1" ‖ hrp ‖
  version ‖ pkh)`. **The prefix is inside the preimage**, so re-labelling a testnet
  address as mainnet fails the checksum: the networks cannot be confused even by an
  attacker who edits the prefix.
- **alphabet**: the Bech32 data set `qpzry9x8gf2tvdw0s3jn54khce6mua7l` (no `1`, `b`,
  `i`, `o`). 37 bytes = 296 bits = 60 characters with 4 zero padding bits, which
  decoding requires to be zero.
- **canonical form is lowercase**; uppercase is rejected rather than normalised, so
  one address has exactly one spelling.

A test sweeps **every single-character substitution** at every data position and
asserts each is caught (checksum, padding, or version) — never silently accepted.

## Wallet-store format (`wallet.vwlt`)

Separate from chain storage: nothing is written into the economic store, body store,
header store, or chain configuration.

```text
magic        [4]   "VWLT"
version      u32   = 1
network      u8    0 mainnet | 1 testnet | 2 devnet
flags        u8    0 = plaintext (bit 0 = encrypted: a different layout after
                   the shared prefix; see Wallet-Encryption-Design.md §4)
reserved     [2]   zero
chain_id     u32
birth_height u64
key_count    u32
per key, ordered by pkh (deterministic):
  kind       u8    0 secret | 1 watch-only pubkey | 2 watch-only address
  secret     [32]  zeros unless kind 0
  pubkey     [32]  zeros when kind 2
  pkh        [32]  must match the public key for kinds 0 and 1
  label_len  u32 + label (UTF-8, <= 128 B)
integrity    [32]  BLAKE3("Veltris/wallet-store/1" ‖ everything above)
```

- **Atomic writes**: temp file → `fsync` → rename → directory `fsync`. A crash leaves
  the previous wallet or the new one, never a torn one.
- **Corruption detection**: the trailing BLAKE3 is checked *before* any field is
  interpreted; a corrupt file is refused, never partly trusted. A tampered public key
  or `pkh` is caught even if the digest is re-sealed.
- **Deterministic recovery**: keys are ordered by `pkh`, so the encoding is canonical
  and import order cannot change the file.
- **Exclusive lock**: `WalletLock` mirrors the existing `FrozenDirLock` design —
  Windows `FILE_SHARE_NONE`, elsewhere a `create_new` guard — on a distinct
  `<wallet>.lock`, so a wallet never contends with a node data directory.
- **Permissions**: `0600` on Unix. Windows has no mode bits; the file inherits the
  user profile ACL. Stated as a limitation rather than silently claimed.
- **Backup/export**: `export_backup` writes the same canonical document elsewhere, so
  a backup *is* a wallet file; `import_backup` merges it and refuses a foreign
  network or chain id.
- **Encryption at rest (M-13).** A wallet is plaintext or passphrase-encrypted, by
  an explicit `[wallet] encryption = "none" | "passphrase"` policy in `node.toml`
  (legacy directories without one: a narrow, warned exception). The encrypted form
  is Argon2id + XChaCha20-Poly1305 over the whole payload; the passphrase comes
  only from `--passphrase-fd`, the systemd credential `veltris-wallet-passphrase`,
  or a no-echo prompt. `veltris-node wallet encrypt` and `wallet decrypt` are the
  explicit migrations, each with its backup. A plaintext wallet (`none`) still
  depends only on filesystem permissions. See
  [Wallet-Encryption-Design.md](Wallet-Encryption-Design.md); M-13 itself is not
  yet met (its evidence and governance steps are outstanding).

Wallet *state* is never stored — it is always re-derived from the chain, so a stale
file can never contradict consensus.

## Ownership detection

An output belongs to the wallet iff its `pkh` is in the keyring. Because the `pkh`
comes from the consensus rule, ownership detection cannot disagree with what the
chain will let the wallet spend. `verify_against_chain` proves the wallet's confirmed
set equals the wallet-owned subset of `EconomicChain::utxo_set()`.

## Balance definitions

- **`confirmed`** — every wallet coin on the active chain, mature or not, in flight
  or not.
- **`immature`** — the part of `confirmed` in coinbase coins not spendable at
  `tip + 1` (frozen `COINBASE_MATURITY`).
- **`pending_outgoing`** — the part of `confirmed` consumed by a mempool transaction.
- **`available`** — `confirmed − immature − pending_outgoing`: exactly what coin
  selection may spend.
- **`pending_incoming`** — wallet outputs created by mempool transactions and not
  themselves already spent there. **Not** part of `confirmed`.

## Coin selection

Deterministic, no randomness (privacy-randomised selection is deliberately out of
scope). Candidates are confirmed, mature, not pending-spent, and wallet-owned;
they are ordered **largest first, ties broken by outpoint**, and consumed in that
order. The requirement is recomputed at every step because adding an input raises
the size and therefore the fee. An exact match ends selection with no change output.
Change is created only when it is worth at least `dust_threshold`; otherwise the
remainder goes to the miner rather than creating an uneconomic output. Chosen inputs
are then sorted by outpoint (canonical order, independent of selection order), and a
repeated outpoint is structurally impossible.

Failures are typed: `InsufficientFunds { required, available }`,
`ImmatureFunds { required, available, immature }` when only immature coins would have
covered it, and `TooManyInputs { needed, max }`.

## Fee handling

`SpendPolicy::from_mempool_config` takes the rate from the mempool's own
`min_relay_fee_rate`, so a wallet transaction is relayable by construction — the
wallet invents no fee schedule and there is no network fee oracle.

Because inputs (136 B) and outputs (41 B) are fixed width and a signature is always
64 bytes, `transaction_size(n_in, n_out)` is exact **and signing does not change it**
— there is no change-recalculation problem. A test asserts the formula equals
`Transaction::serialize().len()` both before and after signing. `FeeChoice::Explicit`
is honoured only if it clears `min_relay_fee_rate × size`, else `FeeTooLow { fee, min }`.
All arithmetic is checked (`AmountOverflow`).

## Transaction construction

Two stages, so a watch-only wallet can plan what it cannot sign:

1. **`plan_spend`** — pure, mutates nothing, touches no secret. Refuses an empty
   request (`NoOutputs`) and any output below `MIN_OUTPUT_STARDUST` (`DustOutput`),
   selects coins, fills each input's revealed public key, and lays out the outputs.
   **Canonical ordering**: inputs sorted by outpoint; recipients in request order;
   change always last. The accounting identity `Σin = Σout + fee` is re-derived, not
   assumed. Because the `txid` preimage zeroes signatures, **the plan's `txid` is
   already final**.
2. **`authorize`** — signs with wallet keys.

## Signing

One signature per input over the **existing** sighash (`TxSighashCache` built once,
`sighash` per input, binding chain id, value, and the spent `pkh`). Before signing,
each planned input is re-checked against the coins the wallet still holds
(`UnknownInput` for a stale plan); the owning key must be present (`UnknownKey`),
spendable (`WatchOnlyKey`), and the revealed public key must match. A locked wallet
refuses (`Locked`). Afterwards every input is re-verified with
`verify_input_authorization`; a failure surfaces as `SigningFailed { input_index,
source }` with the frozen verifier's own reason. Ed25519 is deterministic, so the
same spend signs to the same bytes — asserted by a property test.

## Mempool submission

`Wallet::submit` calls `Mempool::admit` and nothing else — admission is never
bypassed, and the mempool's exact `MempoolError` is carried through in
`MempoolRejected`. A transaction becomes pending **only** after acceptance; a
rejected one leaves no trace in the wallet. The wallet never invokes transaction
networking: relay stays a node concern.

## Chain-event handling

- **`connect_block`** — consumes wallet coins the block spends, adds wallet coins it
  creates (recording `height_created` and `is_coinbase`), confirms history.
- **`disconnect_block`** — exactly reverses it, using the full coin data kept in each
  history record, and returns the block's transactions to pending (a coinbase simply
  ceases to exist).
- **`sync_mempool`** — recomputes **all** pending state from the mempool every time,
  so acceptance, removal, and reorganization cannot leave it stale.
- **`sync_from_chain_state`** — adopts the wallet-owned part of the chain's active
  UTXO set: exact, always available, no historical bodies needed. This is the
  convergence path after a reorganization.
- **`verify_against_chain`** — proves cached state equals chain state
  (`StateDivergence` otherwise). Cached wallet state is never trusted over
  active-chain data.

Two nodes with the same keys, chain, and mempool derive the same wallet state — a
property test asserts it.

## Rescan behaviour

`rescan` replays block bodies from `birth_height` to the economic tip, rebuilding
confirmed state *and* history after discarding everything cached first, so a rescan
can only ever agree with the chain. A body the node does not have is reported as
`RescanUnavailable { height }` — never silently skipped. A test prunes a real
`bodies.vbss` from a live chain directory and asserts both the error and that
`sync_from_chain_state` still recovers the full balance without any historical body.

Note: a rescan sees only coins created in blocks. Genesis-allocated coins (used in
tests) come from chain state; **on mainnet the genesis UTXO set is empty — no
premine — so a genesis rescan is complete.**

## Security considerations

- Private keys never reach `Debug`, `Display`, logs, or any error variant; asserted
  by tests over both hex and raw bytes.
- `SecretKey` zeroizes on drop; encode/decode buffers are zeroized.
- The wallet file is **plaintext unless its policy is `passphrase`** (M-13). A
  plaintext wallet is protected only by filesystem permissions (`0600` on Unix; user
  profile ACL on Windows) and by how backups are kept; an encrypted one also needs
  its passphrase. Permissions are access control, not encryption.
- `Wallet::lock()` is an in-memory guard that refuses signing — **not** encryption.
- Addresses are network-tagged and prefix-bound in the checksum, so a mainnet
  payment cannot be sent to a testnet address by editing a prefix.
- Watch-only keys cannot sign, and a watch-only-address entry cannot even be planned
  for (no public key to reveal).

## Tests (80: 43 wallet + 24 store + 13 address)

**Positive** — key generation, import, public-key/`pkh` derivation, address
encode/decode on all three networks, network separation, store round-trip, restart,
backup export/restore, receiving confirmed and pending outputs, spending, exact spend
with no change, spend with change, multi-input signing, fee calculation, mature
coinbase spend (mined and buried 100 blocks), mempool submission, confirmation,
disconnect restoration, heavier-chain reorganization convergence, full rescan.

**Negative** — malformed address, wrong-network address, checksum error (plus an
exhaustive single-character typo sweep), key validity, duplicate import (never
downgrades a secret), insufficient funds, immature coinbase, dust output and dust
change, fee below policy, unknown input (stale plan), mismatched/watch-only signing
key, altered signature (rejected by the frozen verifier *and* by mempool admission),
corrupted store, unsupported version, lock contention, and an unavailable historical
body during rescan (a genuinely pruned `bodies.vbss`).

**Property** — address round-trip, identical keys + chain ⇒ identical state,
identical request ⇒ identical selection, selected inputs cover amount + fee and are
never immature or pending-spent, canonical round-trip of wallet transactions, the
size formula matching serialization before and after signing, deterministic signing,
rescan vs. incremental state, reorg convergence, and no secret in `Debug`/errors.

**Regression** — consensus constants, serialization, authorization, economic
validation (a wallet transaction validated inside a real block by
`validate_economic_block`), mempool admission (including a double-spend refused by
the mempool's own verdict), and that wallet actions never mutate the chain.

## Known limitations

- **No HD wallet / seed phrases** — a flat keyring; backup means backing up the file.
- **Encryption at rest is opt-in per directory** (`[wallet] encryption =
  "passphrase"`); a `none` wallet is plaintext by the operator's explicit choice.
  Windows has no passphrase source yet (OPEN-6).
- **Windows permissions** — no `0600` equivalent; the file relies on the profile ACL.
- **Coin selection is largest-first**, not branch-and-bound or privacy-aware; it
  minimises input count, not linkability.
- **`Wallet::lock()` is advisory** (in-memory), not cryptographic.
- **Rescan needs block bodies**; a pruned node must use `sync_from_chain_state`, which
  recovers balances but not history.
- **Single-signature P2PKH-Ed25519 only** — the only output type consensus can
  authorize.

## Remaining work (deferred, not begun)

JSON-RPC, GUI wallet, mobile wallet, explorer, mining pools, the public economic
testnet, and mainnet launch. Mainnet placeholders remain `Unset`.
