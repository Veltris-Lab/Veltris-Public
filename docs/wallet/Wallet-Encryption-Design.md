# M-13 — Wallet Encryption at Rest: Design Decision

**Status: design under review — NOT IMPLEMENTED.** The decisions in §3 were
approved by the project owner on 2026-10-03 as the basis for this design, and
OPEN-2, OPEN-3 and OPEN-4 were closed by the owner the same day. OPEN-7 is
closed: the dependencies are resolved and in the build (§16). OPEN-1 is
closed: the Argon2 parameters and passphrase minimum are fixed from measurement
(§5.2, §5.4, §8.4). The encryption
itself is not built: `wallet.vwlt` is still plaintext, and
[Mainnet-Criteria](../Mainnet-Criteria.md) **M-13 remains unmet**. The remaining
open items (§21) say exactly what each one blocks.

Scope: local wallet storage of the shipped `veltris-node` stack
([`src/econ_wallet_store.rs`](../../src/econ_wallet_store.rs),
[`src/econ_wallet.rs`](../../src/econ_wallet.rs)). The legacy JSON wallet
(`src/wallet.rs`, ADR-05) is not shipped and is out of scope.

---

## 1. Context — what M-13 requires

[Mainnet-Criteria](../Mainnet-Criteria.md) M-13 (mandatory, Security), tracking
[Technical-Debt](../Technical-Debt.md) W-1:

> **Wallet passphrase encryption** (W-1) — Wallet files can be encrypted with a
> user passphrase; an unencrypted wallet is a deliberate opt-out; a documented
> migration exists.

Three things, and only three: encryption is *possible*, plaintext is a
*deliberate choice*, and a *migration is documented*. M-13 does not require
encryption to be compulsory, a mnemonic (W-2), a change-passphrase command,
protection of operator key files other than wallet files, or protection of a
running process.

## 2. The vulnerability

Every persistent spending key of the economic wallet is stored as its raw
32-byte Ed25519 secret, in the clear, in `wallet.vwlt` (format v1,
`econ_wallet_store.rs` module documentation). The trailing BLAKE3 digest is
unkeyed: it detects accidental corruption, not modification. Protection today is
file mode 0600 inside a 0700 data directory and nothing else. Anyone who obtains
the file — a copy, a backup, a disk image, an attachment to a bug report — holds
the keys.

## 3. Decision

1. **Whole-payload AEAD behind the existing VWLT header (audit Option C).** The
   outer structure, magic, version number and trailing integrity digest are kept;
   the reserved `flags` bit 0 marks an encrypted file; everything that describes
   the wallet's keys — secrets, public keys, `pkh`s, labels, birth height and key
   count — is encrypted and authenticated as one unit. Nothing is left in
   plaintext to support a locked-but-syncing mode (Option D is not designed).
2. **Primitives:** Argon2id for the passphrase, XChaCha20-Poly1305 for the
   payload, the OS CSPRNG for salt and nonces, `zeroize` for secrets in memory.
   Provided by the RustCrypto crates `argon2` and `chacha20poly1305` (§16).
3. **Plaintext is an explicit operator choice,** never a fallback. Directories
   that predate M-13 keep working as legacy plaintext; new ones must choose
   (§7, OPEN-2 closed).
4. **Migration is explicit,** in both directions, with a backup first and
   verification before success is reported. No automatic migration (§9).
5. **Unlock input:** non-echoing terminal prompt or an inherited file descriptor
   for operator commands; systemd credentials for services (§8).
6. **Passphrases:** length over composition; no composition or rotation rules
   (§8.4, OPEN-4 closed).
7. **Running node:** unlock at open; keep the derived key, never the passphrase;
   saves preserve the encryption state (§13).
8. **M-1 session keys** never enter any payload, backup or migration output (§12).
9. **Backups of an encrypted wallet are encrypted** (§10).
10. **Governance** requirements apply in full and are sequenced after local
    implementation, not waived (§18, OPEN-3 closed).
11. **Local storage only** — no consensus, P2P or serialization change (§17).

## 4. Encrypted file layout

### 4.1 The v1 decoder this layout must respect

Verified against `src/econ_wallet_store.rs` at `aeb6204`:

- `HEADER_LEN` = 4 + 4 + 1 + 1 + 2 + 4 + 8 + 4 = **28** bytes (line 81);
  `INTEGRITY_LEN` = 32 (line 82).
- v1 offsets: magic 0–3, version 4–7, network 8, **flags 9**, **reserved 10–11**,
  chain id 12–15, birth height 16–23, key count 24–27, key records from 28,
  BLAKE3 in the last 32 bytes.
- `load` refuses a file over `MAX_WALLET_FILE_BYTES` from metadata before reading
  (line 759). `decode` then checks, in this order: length ≥ 60 (line 578), magic
  (584), `version == 1` (588), the BLAKE3 digest over `bytes[..len − 32]` with the
  tag `"Veltris/wallet-store/1"` (595–600), a known network byte at offset 8
  (602), and **`flags & 0x01` → `Encrypted` (605–606)** — before it reads the
  reserved bytes (608), offset 12 or anything after.
- That order has been unchanged since Phase 115 (`8e93f40`); the M-1 change
  (`0a4d7eb`) did not touch `decode`.

### 4.2 Layout

All integers little-endian. Offsets from the start of the file.

| offset | size | field | value / rule |
|---:|---:|---|---|
| 0 | 4 | `magic` | `"VWLT"` (as v1) |
| 4 | 4 | `version` | `1` (as v1 — see §4.4) |
| 8 | 1 | `network` | as v1 |
| 9 | 1 | `flags` | `0x01` = encrypted; `0x00` = plaintext v1; any other value refused as `Corrupt` |
| 10 | 2 | `reserved` | zero (as v1) |
| 12 | 4 | `chain_id` | as v1 |
| 16 | 1 | `suite` | `1` = Argon2id (version `0x13`, 32-byte output) → XChaCha20-Poly1305. Other values: `UnsupportedEncryption` |
| 17 | 3 | `suite_reserved` | zero |
| 20 | 4 | `argon2_m_kib` | Argon2 memory cost, KiB (u32) |
| 24 | 4 | `argon2_t` | Argon2 passes (u32) |
| 28 | 4 | `argon2_p` | Argon2 lanes (u32) |
| 32 | 16 | `salt` | random per wallet (§5.3) |
| 48 | 24 | `nonce` | random per write (§5.3) |
| 72 | 4 | `ct_len` | byte length of `ciphertext`, **including** the 16-byte tag (u32) |
| 76 | `ct_len` | `ciphertext` | XChaCha20-Poly1305 output, combined form: encrypted payload (`ct_len − 16` bytes) ‖ Poly1305 tag (16 bytes) |
| 76 + `ct_len` | 32 | `integrity` | §4.5 |

`ENC_HEADER_LEN = 76`. The file length must equal `76 + ct_len + 32` **exactly**;
anything else is `Corrupt`. Minimum `ct_len` is 28 (12-byte minimum payload +
16-byte tag), so the smallest encrypted file is 136 bytes.

**Associated data** is exactly bytes `[0, 76)` — magic through `ct_len`
inclusive: the v1 identity fields, `suite` and its reserved bytes, all three
Argon2 parameters, salt, nonce and the ciphertext length. Changing any of them
makes decryption fail. The ciphertext, tag and BLAKE3 trailer are not associated
data.

**Payload** (the AEAD plaintext):

```text
birth_height u64
key_count    u32
key_count × key record, ordered by pkh — byte-identical to the v1 record:
  kind u8 · secret[32] · pubkey[32] · pkh[32] · label_len u32 · label[label_len]
```

Every v1 per-record rule is unchanged (kinds 0/1/2; secret ↔ pubkey ↔ pkh
consistency; label ≤ 128 bytes and UTF-8; payload consumed exactly). It has no
inner digest: the AEAD tag authenticates it.

### 4.3 Refusal order (new decoder)

Everything before key derivation is cheap and allocation-bounded: size cap (from
metadata) → length ≥ 60 → magic → version → BLAKE3 trailer → network byte →
flags → reserved bytes → expected network and chain id (`WrongNetwork` /
`WrongChainId`) → length ≥ 136 → `suite` and `suite_reserved` → `ct_len`
consistency → Argon2 parameters against the decoder caps (§5.2). Only then is an
unlock secret requested, Argon2 memory allocated, and the key derived.

### 4.4 Old binaries: proof of safe refusal

Given an encrypted file, every binary since Phase 115 — release 0.1.37 included:

1. reads at most `MAX_WALLET_FILE_BYTES` (the encrypted writer never exceeds it);
2. finds length ≥ 136 > 60, magic `VWLT`, version 1;
3. verifies the BLAKE3 trailer, which the encrypted writer computes with the v1
   tag over the same span (§4.5);
4. finds a known network byte at offset 8 — unchanged from the plaintext file;
5. finds `flags & 0x01` and returns **`Encrypted`** before reading offset 10 or
   beyond.

`Wallet::open` propagates the error; it creates a file only when none exists, so
an old binary never replaces an encrypted wallet. A new version number would
instead surface as `UnsupportedVersion`; keeping version 1 is what makes the
refusal say what happened.

### 4.5 The trailing BLAKE3 digest — retained

It covers `"Veltris/wallet-store/1"` ‖ bytes `[0, 76 + ct_len)`: the whole header,
the encryption fields, the ciphertext and the tag — every byte of the file
except itself.

It is retained for two reasons, and has no security role:

- **Old-binary refusal.** Step 3 of §4.4 needs it. Without it, old binaries
  would report `Corrupt("integrity check failed")` — still a refusal, but one that
  tells an operator their wallet is damaged when it is not.
- **Damage triage before key derivation.** A file damaged by storage is
  classified `Corrupt` without asking for a passphrase or spending an Argon2
  derivation, and is never reported as a wrong passphrase.

It is not authentication: anyone can recompute it. Integrity and authenticity of
everything that matters come from the AEAD tag alone. A modified file with a
recomputed digest fails at decryption (`BadPassword`).

### 4.6 Accepted leakage

The plaintext header reveals network, chain id, that the
file is encrypted, its KDF cost, and — through `ct_len` — the approximate number
and label sizes of its keys. Payload padding is not part of this design.

## 5. Cryptographic construction and parameters

### 5.1 Construction

- **KDF:** Argon2id, version `0x13`, output 32 bytes; password = the passphrase
  bytes (§8.4); salt = the file's 16-byte `salt`; no Argon2 secret value and no
  Argon2 associated data. Parameters are read from the file, so a wallet written
  with one cost opens in a build whose default has since changed (within the
  caps).
- **AEAD:** XChaCha20-Poly1305 with the Argon2 output as key, the file's 24-byte
  nonce and §4.2's associated data.
- RFC 9106 §4 sizes match: it recommends a 128-bit salt and a 256-bit tag
  (Argon2 output) for both of its recommended options.

### 5.2 Parameters: writer defaults and decoder caps are separate

**Writer default** — what this build writes into a new or re-keyed wallet. One
fixed value per build; not operator-configurable in the first implementation.

**Decoder caps** — what this build will agree to *derive* from a file. They
bound the work a hostile or damaged file can demand, and are checked before any
allocation. Lower bounds are Argon2's own validity rules, nothing stricter: a
file cannot be weakened by an attacker without the passphrase, because the
parameters feed the derivation and are associated data.

| | memory `m` (KiB) | passes `t` | lanes `p` |
|---|---|---|---|
| **writer default** | 65,536 (64 MiB) | 3 | 4 |
| decoder lower bound (Argon2 validity, RFC 9106 §3.1) | ≥ 8·`p` | ≥ 1 | ≥ 1 |
| **decoder cap** | ≤ 131,072 (128 MiB) | ≤ 8 | ≤ 8 |

Other input caps, all fixed: passphrase 1–1,024 bytes to unlock, 12–1,024 bytes
to set (§8.4); file ≤ 8 MiB (existing `MAX_WALLET_FILE_BYTES`); salt exactly 16
bytes; nonce exactly 24 bytes; `ct_len` exactly as §4.2; output exactly 32 bytes.

**The resource envelope these values are fitted to.** The repository defines no
minimum supported RAM. What it does say:

- [Infrastructure-Requirements](../testnet/Infrastructure-Requirements.md) §1,
  "Recommended per role": the smallest role, a community node, is 1 core and
  512 MB; seed, mining and faucet hosts are 1 GB. These are recommendations,
  sized from measurement, not a stated minimum.
- [Public-Testnet-Guide](../testnet/Public-Testnet-Guide.md) §1: "100 MB for a
  node" — the node's own footprint, measured before wallet encryption existed.
- The node and faucet units set `MemoryMax=2G`, described as "a blast radius",
  not a sizing target.
- CPU: "any x86-64"; deployment is validated on Debian 13.
- Unlock happens inside `Node::open`, after the chain is opened, so the KDF's
  memory is added to a running node's — briefly, since it is freed as soon as
  the key is derived.

The values below are fitted to the 512 MB smallest recommended role. If the
project later defines a smaller supported minimum, the cap must be revisited.
An encrypted wallet adds the writer default's 64 MiB, briefly, at every unlock;
the "100 MB for a node" line must say so when encryption ships. Plaintext
opt-out nodes are unaffected.

**Why the writer default is 64 MiB, t = 3, p = 4.**

- It is RFC 9106 §4's **SECOND RECOMMENDED** option verbatim — Argon2id, t = 3,
  p = 4, m = 2^16 KiB, 128-bit salt, 256-bit tag — "suggested as a default
  setting for memory-constrained environments" (§7.4). The FIRST option needs
  2 GiB, four times the smallest recommended host and the whole of `MemoryMax`.
- Measured (§5.4): about 0.14 s per unlock on one core of the development
  host, about 0.18 s when confined to one CPU and a 512M memory limit; peak
  resident memory about 65 MiB. This meets §5.4's acceptance bound (≤ 1 s,
  ≤ 128 MiB added) with a margin of about five times for slower hosts.
- 64 MiB is 12.5 % of the smallest recommended host at its moment of unlock.
- Considered and not chosen: 32 MiB, t = 3 (about 0.06 s, 33 MiB) halves the
  memory an attacker must spend per guess, for a saving no supported host needs;
  128 MiB, t = 3 (about 0.28 s, 129 MiB) would take a quarter of the smallest
  recommended host at every unlock.
- Lanes: `argon2` 0.6.0 is built without its `parallel` feature, so lanes run in
  sequence. Measured times for p = 1, 2, 4 and 8 are equal within noise, and
  memory is unchanged. p = 4 follows RFC 9106 §4 step 4 ("Select p=4 lanes"),
  keeps the RFC profile verbatim, and leaves room for a future parallel
  implementation to cut unlock time without a format change.

**Why the decoder caps are 128 MiB, 8 passes, 8 lanes.** A file's parameters are
attacker-controlled until the AEAD tag is checked, and the tag cannot be checked
without first doing the work. The caps bound that work.

- **Memory ≤ 128 MiB:** twice the writer default, so a future build can raise its
  default without making current readers refuse its files. A worst-case file
  costs about 129 MiB peak — a quarter of the smallest recommended host and
  one-sixteenth of `MemoryMax`.
  - 256 MiB was the earlier candidate and is not adopted. It would let an
    untrusted file claim half of the smallest recommended host.
  - §5.4's memory-limit check shows what happens when a derivation exceeds a
    cgroup limit: the process is killed by the out-of-memory killer, not handed
    an allocation error. Fallible allocation therefore cannot replace the cap;
    the cap must keep the work below any limit a supported host will have.
- **Passes ≤ 8:** the worst case, 128 MiB × 8, took about 0.57 s on the
  development host and about 0.66 s confined to one CPU — well under §5.4's
  30-second bound even on a host ten times slower — and leaves room for a future
  default up to 8 passes.
- **Lanes ≤ 8:** lanes cost neither time nor memory in this build (above). Twice
  the default is ample; nothing in RFC 9106's procedure asks for more.

**Checked before any allocation or Argon2 work,** in this order, after §4.3's
structural checks:

1. `argon2_t` in 1..=8, `argon2_p` in 1..=8, and `8 × argon2_p ≤ argon2_m_kib ≤
   131,072`, compared as `u32` — a `u32` field cannot overflow these bounds;
2. `Params::new(m, t, p, Some(32))` succeeds; its error is a refusal, never
   retried with other values;
3. `Params::block_count()` ≤ 131,072, and the allocation size
   `block_count.checked_mul(Block::SIZE)` succeeds (at most 128 MiB, so it fits
   `usize` on 32-bit targets too);
4. the passphrase is 1–1,024 bytes (12–1,024 when setting one, §8.4).

Only then is the working memory allocated, with `Vec::try_reserve_exact` so an
allocator refusal becomes an error, then wrapped in
`Zeroizing<Box<[argon2::Block]>>` (§5.3). The writer never writes parameters
outside the caps; a compile-time assertion keeps the default inside them.

### 5.3 Randomness and memory hygiene

- **Salt:** 16 bytes from the OS CSPRNG (`rand_core::OsRng` 0.6, already used for
  key generation), drawn when a wallet is first encrypted or re-keyed; constant
  for that wallet otherwise.
- **Nonce:** 24 fresh bytes from the OS CSPRNG on **every** write of an encrypted
  file, backups included. Never reused, derived or counted. The 192-bit random
  nonce is why XChaCha20 is chosen over ChaCha20 or AES-GCM.
- **Zeroization — what is wiped.** On every ordinary drop path (success, error
  return, panic unwind):
  - the wallet's own holders: the passphrase buffer, the derived key and the
    decrypted payload are `zeroize::Zeroizing`; the payload before encryption is
    zeroized explicitly;
  - Argon2's working memory (RFC 9106 §4 step 9's "memory-wiping option"):
    `argon2` 0.6.0 frees the memory it allocates itself without wiping it, so the
    derivation runs in caller-owned blocks, a `Zeroizing<Box<[argon2::Block]>>` of
    `Params::block_count()` blocks passed to `hash_password_into_with_memory`;
  - inside `argon2` (its `zeroize` feature): the 64-byte prehash H0 once the
    first blocks are filled, and the final block hash;
  - BLAKE2b hasher state and input buffer (`blake2`'s `zeroize`, through `digest`
    and `block-buffer`) — including the buffer in which Argon2's prehash absorbs
    the passphrase;
  - the cipher key in `XChaCha20Poly1305`, the ChaCha20 core state, the one-time
    Poly1305 key, the Poly1305 state, and the buffered keystream
    (`chacha20poly1305`'s and `poly1305`'s `zeroize`, and `block-buffer`'s).
- **Zeroization — what is not guaranteed.** Stack temporaries the crates do not
  wipe: in `argon2`, the 1 KiB buffers from which each lane's first blocks are
  built, `blake2b_long`'s output buffers and the block-compression temporaries;
  BLAKE2b's and ChaCha20's round-function locals; the XChaCha subkey from
  HChaCha20. Also outside any guarantee: copies the compiler makes when values
  move, CPU registers and caches, swap, core dumps and other operating-system
  effects this design does not control, and anything left when a process ends
  without running destructors. This is best-effort hygiene, not complete
  erasure of passphrase-derived material.

No construction of our own: no hash used as a KDF, no hand-built MAC, no nonce
scheme.

### 5.4 Benchmark record (OPEN-1 closed)

**Method.** A throwaway crate outside the repository, with the committed
declarations of `argon2` 0.6.0, `blake2` 0.11.0 and `zeroize`, the repository's
`Cargo.lock` and Rust 1.97.0, release profile. Each derivation is the production
shape: Argon2id, version `0x13`, 32-byte output, caller-owned
`Zeroizing<Box<[Block]>>` memory reserved with `try_reserve_exact`,
`hash_password_into_with_memory`, a synthetic passphrase and a fixed synthetic
salt. One process per configuration, run one at a time at `nice 10`: one
warm-up derivation, then n measured ones (n = 7 unless stated); median, minimum
and maximum wall time; peak resident memory from the process's `VmHWM`.

**Host.** A desktop-class x86-64 development VM: Debian 13, 4 logical CPUs, 8 GiB
RAM class, other desktop work running (load average 2–3), and a private-testnet
`veltris-node` running throughout, untouched. The values are chosen against the
smallest recommended host (§5.2), not this one.

**Unconstrained** (ms; peak memory includes about 1–2 MiB of process baseline):

| m | t | p | median | min–max | peak |
|---|---|---|---|---|---|
| 19 MiB | 2 | 1 | 20.0 | 17.9–25.2 | 21 MiB |
| 32 MiB | 2 | 4 | 47.5 | 40.1–56.3 | 33 MiB |
| 32 MiB | 3 | 4 | 62.6 | 60.6–65.3 | 33 MiB |
| 46 MiB | 1 | 4 | 51.2 | 47.5–55.2 | 47 MiB |
| 64 MiB | 1 | 4 | 66.1 | 60.0–74.8 | 65 MiB |
| 64 MiB | 2 | 4 | 96.5 | 94.4–109.1 | 65 MiB |
| **64 MiB** | **3** | **4** | **137.6** | 126.7–216.3 | **65 MiB** |
| 64 MiB | 4 | 4 | 210.8 | 196.4–230.7 | 65 MiB |
| 64 MiB | 8 | 4 | 264.7 | 262.7–383.0 | 65 MiB |
| 64 MiB | 3 | 1 | 136.3 | 128.2–141.7 | 65 MiB |
| 64 MiB | 3 | 2 | 133.8 | 128.4–142.6 | 65 MiB |
| 64 MiB | 3 | 8 | 133.5 | 131.1–160.1 | 65 MiB |
| 128 MiB | 1 | 4 | 107.5 | 105.2–107.9 | 130 MiB |
| 128 MiB | 2 | 4 | 203.4 | 193.9–208.8 | 129 MiB |
| 128 MiB | 3 | 4 | 284.4 | 264.4–291.6 | 129 MiB |
| **128 MiB** | **8** | **4** | **570.8** | 552.1–637.8 | **129 MiB** |
| 128 MiB | 8 | 8 | 557.9 | 555.2–583.6 | 129 MiB |
| 256 MiB | 1 | 4 | 217.1 | 215.5–278.4 | 257 MiB |
| 256 MiB | 2 | 4 | 478.1 | 344.7–571.1 | 257 MiB |
| 256 MiB | 3 | 4 | 501.3 | 496.0–506.7 | 257 MiB |

**Confined to one CPU and 512M** (`systemd-run --user --scope -p MemoryMax=512M
-p MemorySwapMax=0 -p AllowedCPUs=0`; this caps cores and memory, not clock
speed):

| m | t | p | n | median | min–max | peak |
|---|---|---|---|---|---|---|
| 32 MiB | 3 | 4 | 7 | 62.4 | 56.5–86.9 | 33 MiB |
| **64 MiB** | **3** | **4** | 7 | **178.1** | 151.8–197.3 | **65 MiB** |
| 64 MiB | 3 | 1 | 7 | 129.7 | 123.1–139.3 | 65 MiB |
| **128 MiB** | **8** | **8** | 5 | **657.4** | 544.9–755.3 | **129 MiB** |

**Memory-limit check** (`MemoryMax=192M`, `MemorySwapMax=0`, set deliberately to
see how an over-limit derivation fails): 128 MiB, t = 3 completed (three runs,
277 ms median, 129 MiB peak). 256 MiB, t = 1 — one derivation — was killed by the
kernel's memory-cgroup out-of-memory killer at the scope's 192M limit
(`constraint=CONSTRAINT_MEMCG`; systemd recorded a 192M peak). This was a limit
the benchmark set on itself, not exhaustion of the VM's memory, and the same
256 MiB derivations completed unconstrained (above). What it shows is the failure
mode: exceeding a cgroup limit ends the process, and `try_reserve_exact` does not
turn it into an error. That informs the memory cap (§5.2); it does not show 256
MiB is infeasible on every host.

**Not used.** Runs throttled with `CPUQuota=25%` (with 100 ms and 10 ms quota
periods) gave erratic, bimodal timings and are not relied on.

**Findings.** Time grows with `m × t`, plus a fixed first-pass cost (t = 1 is
more than a third of t = 3 at the same memory). Peak memory is `m` plus about
1 MiB and does not depend on `t` or `p`. Lanes change nothing in this build.
Confining to one CPU changed the writer default by less than 0.1 s.

## 6. Error behaviour

| condition | result | key derivation run? |
|---|---|---|
| file over 8 MiB | `TooLarge` | no |
| short, bad magic, unknown version | `Truncated` / `BadMagic` / `UnsupportedVersion` (as v1) | no |
| BLAKE3 trailer mismatch | `Corrupt("integrity check failed")` | no |
| unknown flag bits, non-zero reserved bytes, wrong length for `ct_len` | `Corrupt` | no |
| network or chain id not this node's | `WrongNetwork` / `WrongChainId` | no |
| unknown `suite` | `UnsupportedEncryption { suite }` (new variant) | no |
| Argon2 parameters outside §5.2 | `Corrupt("encryption parameters out of range")` | no |
| encrypted, no unlock secret supplied | `Encrypted` (existing variant) | no |
| AEAD authentication fails | `BadPassword` (existing variant), rendered as "wrong passphrase, or the file was modified" — the two cannot be told apart, and the message does not pretend otherwise | yes |
| authenticated payload breaks a v1 record rule | `Corrupt` | yes |

No path reads an encrypted file as plaintext, retries without decryption, or
starts with an empty or regenerated wallet in its place. Interactive commands may
re-prompt at most three times; non-interactive sources get one attempt. No error,
log line or `Debug` output contains the passphrase, the derived key or payload
bytes.

## 7. Encryption state: file, configuration and legacy (OPEN-2 closed)

The operator's choice is a new `node.toml` table `[wallet]` with key
`encryption = "passphrase" | "none"`. The wallet file's `flags` byte is the
file's actual state.

### 7.1 Precedence

1. **The wallet file's actual state comes first.** If `wallet.vwlt` exists, it is
   classified from its own bytes (§4.3) as plaintext, encrypted or invalid. An
   encrypted file is only ever read by decryption and a plaintext file only by
   the plaintext decoder. **An invalid file is refused** — never treated as
   absent, never replaced.
2. **An explicit setting must agree with the file.** When the setting is present,
   it must match the file's state, or — if there is no file — it decides what is
   created. Any disagreement is a refusal. Configuration never overrides the
   file, and the file never overrides configuration.
3. **Legacy absence is narrow.** A missing `[wallet] encryption` setting is
   accepted in exactly one case: an **existing plaintext** wallet on a network
   profile that existed before M-13 shipped (today, only
   `veltris-private-testnet-1`). That wallet opens as legacy plaintext, with a
   warning at every start. In every other case absence is a refusal. No mainnet
   directory can predate M-13, so the mainnet profile never takes the legacy
   path.

### 7.2 The table

| `[wallet] encryption` | no wallet file | plaintext file | encrypted file | invalid file |
|---|---|---|---|---|
| **absent** (legacy) | **refuse**: set it explicitly | **open as legacy plaintext** on a pre-M-13 profile, warn; config untouched. Other profiles: **refuse** | **refuse**: set `"passphrase"` | **refuse** |
| `"none"` | create plaintext | open | **refuse**: the file is encrypted | **refuse** |
| `"passphrase"` | create encrypted (new passphrase, §8) | **refuse**: run the encrypt command | unlock; missing or wrong secret → **refuse** | **refuse** |

Rules that hold across the table:

- **Opening never writes configuration.** The legacy path does not add
  `[wallet]`; re-running `init` on an existing directory does not add it either.
  Only an operator edit, or the explicit encrypt command (§9.1), writes it.
- **No silent state change.** Opening never encrypts, decrypts or migrates.
- **New directories are explicit.** `init` on a new directory requires the
  choice (provisionally `--wallet-encryption passphrase|none`) and writes it into
  `node.toml`. Nothing created after M-13 relies on absence.
- **Missing credential, wrong passphrase, unreadable encrypted file:** always a
  refusal, never plaintext.
- `node.toml` is `deny_unknown_fields`: a binary that predates `[wallet]` refuses
  a configuration that has it. That is the known rollback hazard the upgrade
  script already handles by restoring `node.toml` with the binary.

## 8. Unlock-secret sources

### 8.1 Precedence for one invocation

Exactly one source is used; ambiguity is a refusal, not a choice.

1. **`--passphrase-fd N`** (provisional name): read from inherited descriptor
   `N` (`0` = stdin) to end of file.
2. **systemd credential:** if `$CREDENTIALS_DIRECTORY` is set, read
   `$CREDENTIALS_DIRECTORY/veltris-wallet-passphrase`. If the variable is set and
   the file is missing, **refuse** — a service never falls through to a prompt.
   Supplying both this and `--passphrase-fd` is refused.
3. **Terminal prompt**, only when stdin is a TTY: echo disabled through
   `termios` (`tcgetattr`/`tcsetattr` from `libc`, already a direct Unix
   dependency — no prompt crate is added), echo restored on every exit path
   including interrupt.
4. Otherwise: `Encrypted` — refuse.

### 8.2 systemd (Debian 13, systemd 257)

The shipped unit (`deploy/testnet/linux/veltris-node.service`) has one
credential directive: `ImportCredential=veltris-wallet-passphrase` (Stage 4,
final). `ImportCredential=` requires systemd 254 or later; the validated Linux
baseline is Debian 13 / systemd 257, and nothing broader is claimed.

**Runtime import, not storage.** `ImportCredential=` only imports: systemd looks
the name up in its supported credential stores — the plain `/etc/credstore/`,
`/run/credstore/`, `/usr/lib/credstore/` and their `.encrypted` counterparts,
decrypting a credential found in an encrypted one — and places the result in
the unit's runtime credential directory. It does **not** by itself mean the
credential is encrypted at rest; that depends entirely on how the operator
stored it.

**What Veltris reads.** Only `$CREDENTIALS_DIRECTORY/veltris-wallet-passphrase`.
`$CREDENTIALS_DIRECTORY` is a path that systemd supplies, not the passphrase.
The node does not know or care which store the credential came from.

**Storage (operator).** Operators **should** store the passphrase as an
encrypted systemd credential with the host key:
`systemd-ask-password -n | systemd-creds encrypt --with-key=host --name=veltris-wallet-passphrase - /etc/credstore.encrypted/veltris-wallet-passphrase`
(the key is `/var/lib/systemd/credentials.secret`). `--with-key=host` is
explicit because the default, `auto`, also binds to a TPM2 where one exists,
which is outside the validated path (below). A root-only plain file in
`/etc/credstore/` is also imported and works, but is not encrypted at rest.
Encryption is recommended, not required for the node to function.

**TPM2.** TPM2-sealed credentials with the shipped `PrivateDevices=true` +
`ImportCredential=` unit are **not** a supported or validated Veltris path, and
no TPM2 claim is made. On systemd 257, `LoadCredentialEncrypted=` adds
`DeviceAllow=char-tpm rw` to a unit with `PrivateDevices=yes`; in a
transient-unit inspection `ImportCredential=` did not, and no system-manager
TPM test was performed. Nothing in the unit grants TPM device access. This is
neither a Stage-4 nor an M-13 requirement.

Per `systemd.exec(5)` and the Stage-4 checks on the reference host:

- the passphrase is never in `ExecStart=`, the process's arguments,
  `Environment=`, the unit file, or `node.toml`;
- the imported credential is readable only by the unit's user (and root), on a
  read-only mount that is non-swappable where possible;
- a **missing** credential is tolerated by systemd (the unit starts, and
  `$CREDENTIALS_DIRECTORY` may name a directory that does not exist). A
  plaintext wallet then runs without one. An encrypted wallet is refused by
  Veltris — no passphrase was supplied — and the unit fails through the
  existing `StartLimitBurst` rather than running without its wallet;
- a service never falls back to a terminal prompt (§8.1);
- a credential supplied for a plaintext wallet is refused, not ignored.

What a host-stored credential does and does not buy: it protects `wallet.vwlt`
and every copy taken off the host — backups, images, attachments. It does **not**
protect against root on that host, which can read the credential (or, with the
host-key form, decrypt it).

### 8.3 Rejected sources

- **Command-line arguments:** visible in `ps` and `/proc/*/cmdline`.
- **Environment variables carrying the secret:** visible in `/proc/*/environ`,
  inherited by children, and `Environment=` is readable through `systemctl show`.
- **Stored with the wallet or its configuration:** source code, `node.toml`,
  `wallet.vwlt`.
- **Any log.**
- **The `send/` request protocol:** its schema refuses a `passphrase` field today,
  and keeps doing so.
- **Any network-accessible unlock RPC.**

### 8.4 Passphrase rules (OPEN-4 closed)

- **Length over composition.** No uppercase, lowercase, digit or symbol
  requirements, and no forced periodic change.
- **Empty is refused**, from every source, interactive or not.
- **Long passphrases are welcome, and nothing is truncated.** Input is accepted
  up to **1,024 bytes**, a resource bound rather than a policy. Longer input is
  refused, never cut: a descriptor or credential is read up to 1,027 bytes to
  detect it — the longest accepted input is 1,024 bytes plus `\r\n` (1,026),
  and one byte more tells it from anything longer. Reaching 1,027 bytes is
  always overlength; shorter input was read whole and is judged after its line
  ending is removed.
- **Setting a passphrase interactively needs confirmation:** encrypt, create, and
  a future change command (OPEN-5) require it entered twice, identically.
  A non-interactive source cannot confirm. There, the post-write verification
  that re-derives from the same input (§9.1 step 8) is the check.
- **Bytes, exactly:** raw bytes with no Unicode normalization. From a descriptor
  or credential, exactly one line ending is removed — a single trailing `\n`
  or `\r\n` (the newline `echo` and editors add); nothing else is trimmed: not
  a second newline, and not a lone trailing `\r`.
- **Minimum length (OPEN-1 closed): 12 bytes to set, 1 byte to unlock.**
  - **Setting** a passphrase — creating an encrypted wallet, encrypting a
    plaintext one, or a future change command — accepts 12–1,024 bytes and
    refuses fewer than 12, from every source.
  - **Unlocking** accepts any 1–1,024 bytes. The rule protects new choices only:
    an encrypted wallet that already exists, perhaps written by an older or
    another compatible implementation with a shorter non-empty passphrase, must
    stay openable by its owner rather than become permanently inaccessible.
  - **What the 12-byte floor is.** A conservative minimum that refuses obviously
    short passphrases when Veltris wallet encryption is set up or changed. The
    repository has no convention to inherit; this is a deliberate floor, not a
    derived threshold.
  - **What it is not.** It guarantees no strength. Length alone does not
    establish entropy, and a predictable 12-byte passphrase can still be weak.
    Argon2 raises the cost of each guess; it does not turn a low-entropy human
    choice into a high-entropy secret. The documentation's advice — a long,
    unique, generated passphrase — remains the real protection.
- **Operator documentation** will recommend a long, unique passphrase —
  generated, not reused — kept in a password manager or offline, and stored apart
  from wallet backups.

## 9. Migration

Provisional command names; final names go through CLI review and
`docs/testnet/CLI-Reference.md` generation.

### 9.1 Plaintext → encrypted (`veltris-node wallet encrypt`)

1. **Acquire the wallet lock.** Contention means a node is running: **refuse**.
2. **Load the file.** It must be valid plaintext. Already encrypted: report and
   exit without writing.
3. **State what will happen and get acknowledgement** (§9.2) before anything is
   written.
4. **Obtain the new passphrase** (§8; twice on a terminal).
5. **Write the plaintext backup** (§9.2) and `fsync` it and its directory. Any
   failure stops here, with the original untouched.
6. **Encrypt.** Draw a salt, derive the key with the writer default, encrypt with
   a fresh nonce, and write `wallet.vwlt.tmp` by the existing discipline:
   exclusive create at 0600, write, `fsync`.
7. **Verify before replacing.** Read the temp file back, decrypt it with the
   derived key, decode it, and compare to the source: network, chain id, birth
   height, and for every `pkh` its kind, public key, label and — for spendable
   keys — secret. Any difference: remove the temp file and refuse; the original
   is unchanged.
8. **Replace, then verify again.** Rename over `wallet.vwlt` and `fsync` the
   directory. Open `wallet.vwlt` from disk from scratch, re-deriving the key from
   the passphrase, and repeat step 7's comparison. Only then is success possible.
9. **Record the choice.** Set `[wallet] encryption = "passphrase"` in `node.toml`
   (atomic config save). If that fails, say so: the wallet is encrypted, and the
   node refuses to start until the configuration matches — the safe direction
   (§7.2).
10. **Report** success, the backup's location and §9.2's warnings, every time.

**Crash at any step:**

- **Before step 8's rename:** `wallet.vwlt` is the untouched plaintext original.
  A leftover temp file holds ciphertext only, and the next save removes it.
- **After the rename, before step 9:** the wallet is encrypted and the
  configuration still says plaintext or nothing, so the node refuses to start
  until the operator sets `"passphrase"` — or runs the encrypt command again,
  which finishes it (below).

A torn wallet is never possible.

**As implemented (Stage 5, owner decisions of 2026-10-04):**

- **Command:** `veltris-node wallet encrypt --dir <DIR> [--plaintext-backup PATH]
  [--acknowledge-plaintext-backup] [--passphrase-fd N]`. No other command
  migrates.
- **Source states:** `none` + plaintext; no `[wallet]` + plaintext on a network
  allowed the legacy exception (§7.1); and `passphrase` + plaintext (§7.2's
  "run the encrypt command") are migrated. `passphrase` + encrypted is a
  no-op that reads no secret and writes nothing. Everything else is refused.
- **Interrupted migration (state E):** an encrypted wallet with `none` — or no
  `[wallet]`, on a legacy-allowed network only — is finished by the encrypt
  command alone: it unlocks the wallet (the unlock rule, 1–1,024 bytes; one
  derivation), checks network, chain and the document, and writes only the
  policy. It never rewrites the wallet and makes no new backup. A wrong
  passphrase or a modified file is refused; the node itself keeps refusing the
  state.
- **One snapshot:** the backup is a byte-for-byte copy of the wallet file, read
  once under the lock, and the encrypted document is decoded from the same
  bytes. The backup is read back and compared (bytes and document) before the
  wallet is touched.
- **Two derivations, by design:** one to encrypt (step 6), one to reopen the
  installed file from scratch (step 8). Every other command keeps one.
- **Policy write:** a text-preserving edit — the one `encryption = "none"` in
  `[wallet]` becomes `"passphrase"`, or (legacy) `[wallet]` is appended — parsed
  by the configuration parser and required to differ from the original only in
  the policy, built and checked before anything is written. A `node.toml` the
  edit cannot change safely is refused up front; the operator sets the policy
  by hand and the command finishes from there.
- **Atomic configuration:** every `node.toml` write (the policy edit and
  `NodeConfig::save`) is temp, `fsync`, rename, directory `fsync`; never through
  a symlink; mode kept but capped at 0640 (new files 0640); owner kept.
- **Ownership:** the wallet and `node.toml` must share one owner, and the
  command runs as that owner or as root (which gives every file it writes that
  owner). Anyone else is refused before anything is written.
- **No journal:** the wallet file's form and the policy are the whole state.
- **A failure after the rename** never restores the plaintext backup and never
  rewrites the wallet: it is reported loudly, the node refuses to start, and —
  when the installed wallet verified — running the command again finishes it.
- **Reverse migration** (§9.3) is not part of this stage and remains required
  before M-13 is met (§19, §20).

### 9.2 The plaintext migration backup

The backup keeps the wallet recoverable if the new passphrase is lost or the
encrypted file is damaged. It is also, deliberately, **another plaintext copy of
every key**, and the design treats it that way.

- **Mandatory.** Encryption cannot run without it.
- **Location.** By default, the wallet's own directory (the 0700 data directory),
  named `wallet.vwlt.plaintext-backup-<UTC yyyymmddThhmmssZ>`. If that name
  exists the command refuses (it never picks another or replaces one).
  `--plaintext-backup PATH` (provisional) writes it elsewhere instead, for example
  to removable media.
- **Creation.** Always a new file: exclusive create, refusing an existing path or
  a symlink. Mode 0600, then `fsync` of the file and its directory. The tool
  warns if the target directory grants any group or other permission.
- **Acknowledgement.** Before anything is written, the tool states that a
  plaintext copy of every key will be created, and where. On a terminal it asks
  for a typed confirmation: exactly `write plaintext backup` (case-sensitive),
  whatever flags were given. Non-interactively it requires an explicit flag,
  `--acknowledge-plaintext-backup`; without it, it refuses having written
  nothing. A supplied passphrase is never an acknowledgement.
- **After success it is still sensitive.** It is exactly as secret as the
  unencrypted wallet was.
- **Deletion is manual, never automatic.** The tool never deletes it and makes no
  secure-erasure claim. Removing the file removes its name; it does **not**
  guarantee the bytes are gone:
  - SSDs relocate and retain blocks (wear levelling, TRIM timing);
  - journaling and copy-on-write filesystems (btrfs, ZFS) keep older copies;
  - filesystem, VM and cloud snapshots keep theirs;
  - backup systems that already captured the file keep it.

  Overwrite tools cannot promise erasure on any of these. The operator moves it
  offline or destroys it under their own policy.
- **Detection.** `verify-deployment.sh` should warn while a plaintext backup is
  present in the data directory (implementation).
- **Retroactivity.** Every earlier copy of the plaintext wallet — backups,
  snapshots, images, freed blocks — stays plaintext. Encryption cannot be applied
  retroactively. For a wallet holding real value, the remedy for possible earlier
  exposure is new keys and moving the funds, not encryption.

The operator reads this warning in the command's output and in the migration
documentation.

### 9.3 Encrypted → plaintext (`veltris-node wallet decrypt`)

Separate, deliberate, and harder to reach than encryption:

- refused unless `node.toml` **already** says `encryption = "none"` — the
  operator records the opt-out before the tool acts on it;
- requires an explicit flag (provisionally `--write-plaintext`) and, on a
  terminal, a typed confirmation, with a warning that the file will hold every
  key in the clear;
- lock, unlock, back up the encrypted file to
  `wallet.vwlt.encrypted-backup-<UTC…>` (0600, exclusive), write plaintext by the
  atomic save, then re-open and compare as in §9.1.

No other operation writes an encrypted wallet's keys as plaintext.

**As implemented (M-13 reverse migration, owner decisions of 2026-10-04):**

- **Command:** `veltris-node wallet decrypt --dir <DIR> --write-plaintext
  [--passphrase-fd N]`. `--write-plaintext` is required in every mode; at a
  terminal the operator also types exactly `write plaintext wallet`
  (case-sensitive). A supplied passphrase is never an acknowledgement. There
  is no backup-path option.
- **Never edits `node.toml`.** The only input is `encryption = "none"` +
  an encrypted wallet (which the node refuses to start from); the result is
  `none` + plaintext. `passphrase` + encrypted is refused (set `none`
  first); `passphrase` + plaintext is refused (that is the encrypt command's);
  no `[wallet]` + encrypted is refused (an explicit `none` is required, and the
  legacy exception never applies). Already-plaintext states are no-ops.
  The encrypt command keeps its own meaning for `none` + encrypted
  (an interrupted encryption, §9.1); which command runs is the operator's
  explicit choice.
- **One snapshot, one derivation:** the encrypted file is read once under the
  lock and unlocked once (unlock rule, 1–1,024 bytes). The backup
  `wallet.vwlt.encrypted-backup-<UTC yyyymmddThhmmssZ>` is a byte-for-byte copy
  of that snapshot (exclusive, 0600, the wallet's owner, `fsync`ed with its
  directory), read back and authenticated with the key already derived. A name
  collision is refused. No plaintext backup is made.
- **Plaintext:** the persistent document is encoded with the v1 plaintext
  codec, staged (exclusive, 0600, owner), read back and compared, renamed into
  place, then read from disk and compared again — no further derivation.
- **Single-file transaction:** before the rename the state is `none` +
  encrypted (retry); after it, `none` + plaintext (done). No journal, no
  resume state. A failure after the rename is reported loudly with the
  backup's location; nothing is restored automatically.
- **Plaintext temp:** a handled error removes the plaintext temp this command
  created. A hard kill, power loss or crash during staging can leave it
  (0600) until the next save unlinks it; no erasure is claimed.
- Windows: refused (OPEN-6).

### 9.4 Rollback and downgrade

A binary from before this change, given an encrypted wallet, refuses it with
`Encrypted` (§4.4): the node does not start, and nothing is overwritten. Its
message ("the wallet in this data directory could not be opened
(Store(Encrypted)). Restore wallet.vwlt from a backup if it is damaged.", as
observed from a build of `aeb6204`, the last commit before M-13 —
M13-Local-Validation-Report.md (a private development record, not part of the public source))
cannot be changed retroactively.

The rollback documentation must therefore say: **to roll back below the
encryption release, run the decrypt command with the newer binary first** — or
keep the newer binary. Restoring the plaintext migration backup also works, and
is itself a return to plaintext keys.

## 10. Backups

- An encrypted wallet's backup — `Wallet::export_backup`, or the documented
  procedure of copying `wallet.vwlt` with the node stopped — is an **encrypted**
  wallet file: same salt and key, fresh nonce, the same passphrase opens it.
- `import_backup` of an encrypted backup obtains that backup's passphrase through
  §8. It never writes the backup's keys out in a weaker state than the receiving
  wallet.
- A normal backup never decrypts. Plaintext from an encrypted wallet comes only
  from §9.3.
- The upgrade script's backups (binary and `node.toml`) do not include the
  wallet, and this design does not change that.

## 11. Atomic writes and crash safety

The discipline is unchanged for every write, encrypted or not:

1. exclusive create at 0600 (H-6);
2. write;
3. `fsync`;
4. rename;
5. directory `fsync`;
6. re-apply 0600.

For an encrypted wallet the temporary file holds only ciphertext, so a save
interrupted by a crash no longer leaves a plaintext copy behind — and so do
the encrypt migration's temps (§9.1). The one exception is the decrypt
command (§9.3), which stages the plaintext wallet: a hard kill during that
step can leave a 0600 plaintext temp.

An encrypted wallet is **written only when its persistent content changed**
since it was loaded or last saved:

- every write carries a fresh nonce, so rewriting an unchanged wallet would
  change its bytes for nothing;
- it would also break `scripts/validate-deployment.sh`, which asserts that an
  upgrade leaves `wallet.vwlt` byte-identical.

## 12. M-1 session keys

Session keys (`Keyring::import_session_secret`, used by the faucet) stay in the
in-memory session map. The encrypted payload, like the v1 file, is built from
`persistent_keys()` only. Session keys therefore never enter:

- a plaintext file;
- an encrypted payload;
- a backup;
- migration output.

The existing M-1 test is extended to the encrypted format (§19).

## 13. Running node and systemd

- **When unlock happens:** inside `Wallet::open`, during `Node::open` /
  `Node::init_for`.
- **What stays in memory:** the passphrase is zeroized as soon as the key is
  derived. The node keeps only a zeroizing holder of the derived key, salt and
  parameters, for later saves.
- **State is preserved:** `save`, shutdown and backup write the wallet in the
  state it was loaded in. No API takes an encrypted wallet to plaintext except
  §9.3's dedicated operation.
- **Commands that need the unlock secret:** every command that opens an
  encrypted wallet — `start`, `status`, `address`, and `init` on an existing
  directory. With whole-payload encryption the payout address is inside the
  payload too.
- **Unattended start and reboot recovery** work through the systemd credential.
  Unattended nodes without a credential use the deliberate `"none"`.
- **`install-node.sh`** runs `init` unattended, so it must pass an explicit
  choice, and supply the credential when it chooses `"passphrase"`
  (implementation).
- **Windows:** unlock input there is deferred to the Windows release milestone
  (OPEN-6). The Windows bundle is excluded from this release.

## 14. `send`, faucet and mining

- **`send`:** unchanged. The CLI never opens the wallet, the request schema
  carries no secret, and the running node signs with keys already in memory.
- **Faucet:** runs a node in-process, so its wallet follows §7, and its unit
  needs the credential if that wallet is encrypted.
  - The faucet key itself remains a session key (§12).
  - Its key file, `faucet.key`, is an operator key file under Custody §1, not a
    wallet file. M-13 names "wallet files" only, so it stays outside M-13
    (OPEN-8).
- **Mining:** pays `mining.payout_address` from `node.toml` and needs no secret.
  The node still opens its wallet at start, so §13 applies.

## 15. Security properties and non-goals

**Provides:**

- confidentiality and integrity of every persistent key, label and address in
  `wallet.vwlt` and its backups, against anyone without the passphrase;
- a passphrase-guessing cost set by Argon2id;
- detection of any modification, to the header or the payload;
- bounded work for any file, however hostile (§5.2);
- safe refusal by binaries that predate it (§4.4).

**Does not provide, and is not claimed to:**

- protection of a node that is running and unlocked — keys are in its memory;
- protection against root or the node's own user on the host, who can read the
  process, read a host-stored credential, or simply queue a payment in `send/`
  (write access to `send/` remains spending authority);
- secrecy for plaintext copies made before migration, or erasure of the
  migration backup (§9.2);
- revocation: an old encrypted copy still opens with the old passphrase, so
  changing a passphrase does not undo a compromise — new keys do;
- a strong result from a weak passphrase;
- hiding the facts listed in §4.6;
- protection of `faucet.key` (OPEN-8).

## 16. Dependency decision (OPEN-7 closed)

**Approved by the project owner:** the RustCrypto crates `argon2` and
`chacha20poly1305`. No prompt crate: §8.1 uses `libc`.

**Why vetted crates instead of in-tree code:**

- The wallet store has refused to invent this since Phase 115: "Encrypted-at-rest
  storage needs a vetted KDF and AEAD; inventing one here would be worse than not
  having it."
- Nothing in `Cargo.lock` can stand in: there is no password KDF and no AEAD.
- BLAKE3 or SHA-256 used as a password KDF would be a custom construction, with
  none of Argon2's memory hardness.
- This is a deliberate exception to the "prefer dependency-free" principle in
  [Architecture-Decisions](../Architecture-Decisions.md). That principle exists
  for auditability, and hand-written cryptography fails that test far worse than
  a small, widely reviewed dependency.

**Resolved (OPEN-7 closed, 2026-10-03).** Selected from a read-only review of
crates.io metadata and the OSV advisory database, then resolved and built with
Cargo under the pinned Rust 1.97.0:

```toml
argon2 = { version = "0.6", default-features = false, features = ["zeroize"] }
blake2 = { version = "0.11", default-features = false, features = ["zeroize"] }
chacha20poly1305 = { version = "0.11", default-features = false, features = ["alloc", "zeroize"] }
poly1305 = { version = "0.9", default-features = false, features = ["zeroize"] }
```

| crate | resolved | declared MSRV | features enabled | why |
|---|---|---|---|---|
| `argon2` | 0.6.0 | 1.85 | `zeroize` | raw Argon2id derivation into caller-owned memory; no `alloc` (only `hash_password_into` needs it), no `password-hash`/PHC strings, no `getrandom`, no `rayon` |
| `chacha20poly1305` | 0.11.0 | 1.85 | `alloc`, `zeroize` | `alloc` for `Aead::encrypt`/`decrypt` into a `Vec`; `zeroize` wipes the cipher's key and the one-time Poly1305 key, and turns on `chacha20`'s; no `getrandom` |
| `blake2` | 0.11.0 | 1.85 | `zeroize` | not used directly: feature unification turns on `zeroize` in the copy `argon2` uses, and through it `digest`'s and `block-buffer`'s. `argon2`'s own `zeroize` feature does not |
| `poly1305` | 0.9.1 | 1.85 | `zeroize` | not used directly: turns on `zeroize` in the copy `chacha20poly1305` uses, which its own `zeroize` feature does not |

The `blake2` and `poly1305` declarations add no package: each resolves to the
single copy already in the graph, and the lockfile changes only by `zeroize`
edges on `digest`, `block-buffer` and `poly1305`. `cargo tree -e features`
shows `blake2`, `digest` 0.11, `block-buffer` 0.12, `poly1305`, `chacha20`,
`argon2` and `chacha20poly1305` each with `zeroize` enabled, and none of
`alloc`/`getrandom`/`rand_core` on `blake2` or `digest`.

These are the current stable lines. The previous lines (`argon2` 0.5.3,
`chacha20poly1305` 0.10.1 of 2022) would have reused more of `Cargo.lock`, but are
superseded, and both current lines build under Rust 1.97.0.

**Lockfile impact.** No existing package changed version; the only edits to
existing entries are Cargo's version-qualified names (`"digest 0.10.7"`) where
two versions now coexist. Fifteen packages are new: `aead` 0.6.1, `argon2`
0.6.0, `blake2` 0.11.0, `block-buffer` 0.12.1, `chacha20` 0.10.2,
`chacha20poly1305` 0.11.0, `cipher` 0.5.2, `cmov` 0.5.4, `crypto-common` 0.2.2,
`ctutils` 0.4.2, `digest` 0.11.3, `hybrid-array` 0.4.15, `inout` 0.2.2,
`poly1305` 0.9.1 and `universal-hash` 0.6.1, all `MIT OR Apache-2.0`.

- **Reused, already present:** `zeroize` 1.9.0, `cpufeatures` 0.3.0 (from
  `blake3`), `typenum` 1.20.1, `base64ct` 1.8.3, `cfg-if`.
- **New second generations:** `digest` 0.11 beside 0.10, `crypto-common` 0.2
  beside 0.1, `block-buffer` 0.12 beside 0.10. These are the RustCrypto trait
  stack's two generations side by side — `sha2` and `ed25519-dalek` stay on the
  0.10 generation — and `hybrid-array` does for the new generation what
  `generic-array` 0.14 does for the old. This is ordinary version coexistence,
  not a defect.
- **Not added:** no second random-number stack. `rand_core` stays 0.6.4 and
  `getrandom` 0.2.17 only. No `password-hash`, `phc`, `rayon` or `kdf`.

**Randomness.** Salt and nonces come from `rand_core::OsRng` 0.6
(`RngCore::fill_bytes`), the path already used for key generation, converted
into the cipher's nonce type with `XNonce::from([u8; 24])`.

**API proven** by a throwaway probe built outside the repository against these
exact versions, with synthetic inputs only:

- `Argon2::new(Algorithm::Argon2id, Version::V0x13, Params::new(m, t, p, Some(32)))`
  with `hash_password_into_with_memory(pwd, salt, &mut out, &mut blocks[..])`
  over a caller-owned `Zeroizing<Box<[Block]>>` of `params.block_count()` blocks;
- the RFC 9106 §5.3 Argon2id known-answer test passes, and the derivation at the
  writer default (§5.2) matches the Argon2 reference C library byte
  for byte;
- `Params::new` itself refuses `p = 0`, `t = 0` and `m < 8`; §5.2's caps stay
  in front of it;
- `XChaCha20Poly1305::new(&Key::from([u8; 32]))` with
  `Aead::encrypt`/`decrypt(&XNonce, Payload { msg, aad })`; the
  draft-irtf-cfrg-xchacha known-answer test passes; output is payload ‖ 16-byte
  tag, matching §4.2's `ct_len`;
- decryption fails on a flipped ciphertext bit, a flipped tag bit, a flipped
  associated-data bit, truncated associated data, a wrong nonce, truncated
  ciphertext and a wrong key;
- zeroization, checked by an allocator that inspects memory as it is freed (no
  freed memory is read):
  - the `Zeroizing<Box<[Block]>>` holder is all zero when freed on success, on
    an error returned after derivation, on an error returned by `argon2` itself
    after allocation, and on panic unwind; a plain `Box<[Block]>` control is
    freed with its contents intact, so the check is live;
  - a `Blake2b512` holding 100 bytes of synthetic passphrase in its buffer, and a
    keyed `Poly1305`, are both all zero when freed;
  - `XChaCha20Poly1305` and `Blake2bVarCore` are `ZeroizeOnDrop`.

**Advisories.** The repository has no advisory tooling (`cargo audit` and
`cargo deny` are not installed and no script runs them). As a substitute, the
OSV database was queried for each of the fifteen new packages at its resolved
version, after the final resolution: none was listed. That is the extent of the
check; it is not a RustSec or `cargo audit` review.

**Build.** `cargo check --locked` and `cargo test --locked --no-run` succeed
with Rust 1.97.0. Release Checklist A5 still reviews these `Cargo.toml` and
`Cargo.lock` changes when the next release is cut.

## 17. What this does not change

Blockchain consensus, P2P (VFP1, VBP1, VTP1), transaction serialization, block
serialization, VeltrisHash, ASERT, genesis, network identity and the 40,000,000
VLTR maximum supply are untouched. The change is confined to how one local file
is written and read, and to how the node obtains the secret to read it.

## 18. Governance (OPEN-3 closed: sequencing, not exception)

[GOVERNANCE.md](../../GOVERNANCE.md), "Consensus-affecting changes — required
process", lists **"wallet format & cryptography"** among the changes it calls
consensus-critical, which "may change **only** through the full process":

1. **Public specification** — a written proposal opened for public review;
2. **Review** — maintainer and community review reaching rough consensus;
3. **Testnet validation** — implemented behind clear versioning and validated on
   the public testnet;
4. **Coordinated release** — a versioned release with upgrade notes.

It adds: "No consensus change is merged or activated by private decision, and
none ships without testnet validation and coordinated release." Its principles
add transparency and "testnet first". M-13 does not alter blockchain consensus
(§17). The repository nevertheless places wallet format and cryptography in this
category, so all four steps apply to M-13. So do:

- Release Checklist A5: every change since the previous release, `Cargo.toml`
  and `Cargo.lock` included, reviewed;
- Phase 127 C-5: isolated commits, validation before acceptance.

The wallet files are not on the C-1, C-4 or L-16 protected lists.

**The owner's decision (2026-10-03).** GOVERNANCE.md is neither weakened nor
reinterpreted.

- **Allowed now:** M-13 may be designed, implemented and tested locally while
  the repository remains private.
- **Does not count:** local implementation and testing do not satisfy
  steps 1–4.
- **Pending, not waived:** public specification, public review, public-testnet
  validation and coordinated release remain **pending** until their real
  prerequisites exist — a public repository and a public testnet. They are
  carried out then.
- **No substitutes:** no "private public review", and no public repository
  created just to close this item.
- **Not blocked:** local engineering is not held back because those later
  external steps cannot happen yet.
- **M-13 stays unmet** until its technical requirements **and** these governance
  steps are actually satisfied.

This is sequencing, not an exception: the order of work changes; the
requirements do not.

## 19. Implementation and test plan

**First steps:** OPEN-7 (dependency resolution and build, §16) and OPEN-1
(parameters, §5.2 and §5.4) are done; implementation starts from those values.

**Code (when approved):**

- `src/econ_wallet_store.rs`: encrypted encode and decode, suite constants,
  parameter caps, the new error variant, saves that preserve state;
- `src/econ_wallet.rs`: unlock source, cipher holder, change tracking, and the
  encrypt / decrypt / check operations;
- `src/econ_node/config.rs`: `[wallet]` and legacy detection;
- `src/econ_node/profile.rs`: the pre-M-13 profile marker;
- `src/econ_node/mod.rs`;
- `src/econ_node_cli.rs`: commands, `--passphrase-fd`, prompt, the `init` choice;
- `src/econ_faucet/mod.rs`;
- `src/fuzz/shipped.rs`;
- `Cargo.toml`, `Cargo.lock`;
- then the units, `install-node.sh`, `upgrade-node.sh` (rollback text),
  `verify-deployment.sh`, and the operator documentation.

**Tests — each required:**

- **No plaintext on disk.** Secret bytes (raw and hex), labels and `pkh`s are
  absent from the raw encrypted wallet, its backup, and a temp file left by a
  failed save.
- **Passphrase handling:**
  - the correct passphrase opens;
  - a wrong one gives `BadPassword` with nothing loaded.
- **Tampering:**
  - one flipped bit in every header field, the ciphertext and the tag is refused;
  - the same with the BLAKE3 trailer recomputed gives `BadPassword`.
- **Hostile and damaged input:**
  - every truncation prefix and random input is refused without panic;
  - parameters one past each cap, and below each Argon2 lower bound, are refused
    before derivation. Assert this by construction — a capped value that would
    otherwise need gigabytes completes instantly — not by timing.
- **Randomness:** a distinct salt per wallet, and a distinct nonce on every write.
- **Persistence:**
  - save and reopen;
  - no write when nothing changed;
  - the encrypted state survives save, shutdown and backup;
  - export and import of encrypted backups.
- **File creation:** the H-6 creation tests repeated for the encrypted format,
  and file modes.
- **Migration, both directions:**
  - the backup is made first, and acknowledgement is required;
  - `pkh`s, kinds, labels and secrets are identical afterwards;
  - refused while the lock is held;
  - §9.1's crash points simulated.
- **Every cell of §7.2,** including:
  - the legacy path on the pre-M-13 profile only;
  - no configuration write on open;
  - no fallback to plaintext when the credential is missing or wrong.
- **Unlock sources:** descriptor and credential directory; precedence and
  ambiguity refusals; newline handling; empty and over-length input refused,
  never truncated (1,024 bytes accepted bare, with `\n` and with `\r\n`;
  1,025 refused in each form); interactive confirmation mismatch refused;
  an 11-byte passphrase refused when setting one and accepted when unlocking.
- **Old-binary compatibility:**
  - an encrypted file meets every precondition of the shipped decoder up to its
    `Encrypted` return (§4.4);
  - as release evidence, a pre-encryption binary refuses one without writing.
- **Using the wallet:**
  - `send` after unlock, and refusal while locked;
  - watch-only and address-only keys round-trip encrypted.
- **M-1:** session keys are absent from encrypted saves, backups and migration
  output.
- **No leakage:** no passphrase, derived key or payload in `Debug` output, errors
  or logs.
- **Zeroization** where observable: holder types are `Zeroize` /
  `ZeroizeOnDrop`, and the caller-owned Argon2 blocks are all zero after a
  derivation (§5.3).
- **Fuzzing:** the `vwlt_wallet` fuzz target extended to the encrypted layout.

`store_bytes_hold_the_secret_but_debug_of_the_error_does_not` remains true for
plaintext. It gains an encrypted counterpart asserting the opposite.

**Deployment validation, M3B-style on Debian 13:**

- service start with an `ImportCredential=` credential (host-key encrypted);
- refusal with a missing or wrong credential;
- reboot recovery;
- migration both ways;
- upgrade and rollback across the change;
- a legacy testnet directory starting unchanged.

## 20. Evidence required before M-13 is marked met

1. **Encrypted wallets:** implementation merged, and every §19 test passing in a
   serialized B1 run of the release commit.
2. **Deliberate opt-out:** §7 implemented and tested, with plaintext unreachable
   by fallback.
3. **Documented migration:** §9 published in the operator documentation, with
   the backup, retroactivity and rollback warnings.
4. **Deployment evidence:** §19's Debian 13 validation recorded.
5. **Parameters:** the implemented constants match §5.2 and §8.4, and §5.4's
   record is committed.
6. **Governance:** all four GOVERNANCE.md steps actually completed (§18), each
   with its evidence named.
7. **Status:** a Mainnet-Criteria M-13 status paragraph, in a reviewed commit,
   citing the above. Until then M-13 stays unmet.

## 21. Open items

| id | item | state | blocks |
|---|---|---|---|
| OPEN-1 | Argon2 writer default, decoder caps, and minimum passphrase length | **closed**: §5.2 and §8.4, from §5.4's record | — |
| OPEN-2 | Directories without `[wallet]` | **closed** (§7) | — |
| OPEN-3 | Governance while private | **closed**: sequencing (§18) | — (the governance steps themselves still gate M-13's status) |
| OPEN-4 | Passphrase rules | **closed** (§8.4); the minimum length moves to OPEN-1 | — |
| OPEN-5 | Change-passphrase command (new salt and key) | recommended; not required by M-13 | nothing |
| OPEN-6 | Unlock input on Windows | deferred to the Windows release milestone | a Windows release only; not Linux M-13 |
| OPEN-7 | Crate versions, features, API and lockfile delta | **closed** (§16): resolved, built with Rust 1.97.0, API proven | — |
| OPEN-8 | `faucet.key` and other operator key files | outside M-13, which names wallet files only; tracked under [Custody](../release/Custody.md) | nothing in M-13 |

None of the remaining items prevents implementation from continuing.

## Related

- [Mainnet-Criteria](../Mainnet-Criteria.md) M-13 · [Technical-Debt](../Technical-Debt.md) W-1
- [Wallet-Core-Implementation-Status](Wallet-Core-Implementation-Status.md) — the v1 format and its security notes
- [Architecture-Decisions](../Architecture-Decisions.md) ADR-05 — the legacy wallet's format decision
- [Custody](../release/Custody.md) — faucet and signing-key custody
- [Infrastructure-Requirements](../testnet/Infrastructure-Requirements.md) — host sizing and the unit's memory limit
- [GOVERNANCE.md](../../GOVERNANCE.md)
- RFC 9106, *Argon2 Memory-Hard Function for Password Hashing and Proof-of-Work Applications* — §3.1 input ranges, §4 parameter choice, §7.4 recommendations
