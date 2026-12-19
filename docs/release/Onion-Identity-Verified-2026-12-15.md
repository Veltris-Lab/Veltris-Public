# The recovered key material IS the published bootstrap onion — verified

Settled on 2026-12-15 by reading **only public key material**. No secret-key byte
was read, decoded, printed, exported or copied, and the original disk is
unmodified.

## The result

The published bootstrap address is
`g4nddfctuj2qzzag6owlw5vvrnumpjakbsh7zc6tqeywmu3qielufkqd.onion`.

A v3 onion address is `base32(pubkey‖checksum‖version)`, so its **first 52
characters carry the 32-byte public key**. Base32-encoding the 32 bytes that
follow the `== ed25519v1-public: type0 ==` header at offset **1,340,350,464** of
`Veltris-Debian13/Snapshots/{08f7f0fe-…}.vdi` gives:

```
derived from disk : g4nddfctuj2qzzag6owlw5vvrnumpjakbsh7zc6tqeywmu3qielq
published address : g4nddfctuj2qzzag6owlw5vvrnumpjakbsh7zc6tqeywmu3qielu
                                                                       ^
```

**51 of 52 characters identical**, and the 52nd differs only in the way it has to:

* 51 characters × 5 bits = **255 bits**, all matching.
* The 52nd character's **top bit is bit 256** of the key — the last one. It is
  **1 in both** (`q` = 16 = `10000`, `u` = 20 = `10100`).
* Its remaining four bits differ because the real address continues into the
  2-byte checksum, while a bare 32-byte encoding pads with zeros.

So **all 256 bits of the public key match.** This is not a prefix resemblance; it
is the whole key.

## The disk holds three distinct hidden services, and only one is this one

The earlier count of six secret-key headers could not say which service was
which. The offsets now do, because Tor writes a service's key files into adjacent
filesystem blocks:

| secret header | public header | gap | service |
|---|---|---|---|
| 883,513,025 / 883,523,024 | 883,523,138 | — | `gbohqmbq…` |
| 1,212,608,512 | 1,212,612,608 | 4,096 B | `33a3yiff…` |
| **1,340,346,368** | **1,340,350,464** | **4,096 B** | **`g4nddfct…` — the bootstrap** |
| 1,921,525,441 / 1,921,535,440 | 1,921,535,554 | — | `gbohqmbq…` again |

The bootstrap's secret key is therefore at **1,340,346,368 + 32**, one block
before the public key that matches the published address. **Those bytes have not
been read.** Their presence is established by the header; their identity by
adjacency; neither required looking at them.

## What was *not* done, and why the clone plan changed

Decision asked for a disposable clone for any offline extraction. Two facts
removed the need, and one removed the possibility:

1. **No mount was needed.** Deriving the address needs the *public* key, which is
   32 bytes at a known offset. A read-only `dd` of 32 bytes answers the question
   that mounting a filesystem was going to answer.
2. **No write ever occurred.** The disk's mtime is
   `2026-12-05 04:30:18.731755000 +0300` before and after every read this cycle,
   and its size is unchanged at 12,960,399,360 bytes.
3. **The clone would not have fitted.** `{08f7f0fe-…}` is the deepest leaf of a
   six-level differencing chain recorded in `Veltris-Debian13.vbox`:
   `Veltris-Debian13.vdi` → `{2605b6de}` → `{2b8773ab}` → `{8e7821df}` →
   `{64c7fe41}` → `{08f7f0fe}`. Mounting it requires **all six, 86.5 GB**, against
   **64 GB free** on the host. A leaf-only copy cannot be mounted, and the full
   chain does not fit.

Reading 32 public bytes in place is both weaker in effect and stronger in result
than the clone would have been.

## Proposed secure recovery and backup procedure — for approval

Nothing below has been done.

**Step 1 — make room, without touching the chain.** 64 GB free is not enough for
a 86.5 GB chain copy. Either free ~30 GB elsewhere, or attach external storage.
Do not delete a snapshot to make room: merging a snapshot *writes to the chain*,
and this leaf is now evidence.

**Step 2 — copy, never move.** `VBoxManage clonemedium` on the leaf with its
parents present, or a byte copy of all six files to the external target. Verify
by digest. The originals stay where they are, read-only.

**Step 3 — extract on the copy only, offline.** Mount the cloned chain read-only
on a host with no network route. Take `/var/lib/tor/veltris-bootstrap/`:
`hs_ed25519_secret_key`, `hs_ed25519_public_key`, `hostname`. Confirm `hostname`
reads the published address — that is the third independent confirmation, after
the public-key derivation above and the record file.

**Step 4 — back it up as a secret, not as a file.** Two copies on separate
offline media, each encrypted under a passphrase held by a person rather than a
machine, with the digest of each recorded in a place that is not the media. Never
on this host's filesystem, never in the repository, never in a report. Two-person
custody for the restore, matching the C-6 rule the ceremony already applies.

**Step 5 — prove the restore before trusting it.** On a disposable host with no
network, start Tor with the restored directory and confirm it publishes the same
address. Only then is the identity *recovered* rather than *recoverable*.

**Step 6 — then, and only then, decide about restarting.** That is a separate
authorization. Nothing in this document starts a bootstrap, publishes a seed, or
changes the live network.

## Status

**Recoverable, and now also *identified*.** What remains unproven is only that
the secret key at 1,340,346,368 derives the public key at 1,340,350,464 — which
adjacency makes near-certain and only step 5 makes certain. The 2026-12-14
statement that the identity was permanently lost is fully retracted; the
replacement-identity and seed-transition plan is a fallback, not the path.
