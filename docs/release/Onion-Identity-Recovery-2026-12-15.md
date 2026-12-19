# The public-testnet onion identity: recoverable

**Status: RECOVERABLE, pending one controlled extraction that is not yet
authorized.** This supersedes the 2026-12-14 statement that the identity was
permanently lost. That statement was wrong, and it was wrong in an instructive
way: it rested on a search of the host filesystem alone.

## What the earlier conclusion was based on, and why it was not enough

A `find` over the backup root under the operator home and `C:\VeltrisSign` for
`hs_ed25519_secret_key*` and `*onion*key*` returned **zero files**, and no
`hostname` file either. That is still true, and a wider search run since -- every
path on C: and D: to depth 8 -- also returns zero. The host has no copy.

It was also predictable from the provisioning script. `setup-onion.sh` puts the
identity in `/var/lib/tor/veltris-bootstrap` on the bootstrap machine and says
of itself, in its own header, that it does not *"read, print, move or copy the
secret key"*. So no backup was ever taken, by design. That much of the earlier
finding stands.

What did not follow is "therefore it is gone". The bootstrap ran in a **local
VirtualBox VM**, and a VM's disk is a file on this host. Searching the host's
*filesystem* for a key that lives inside a guest's *filesystem* could only ever
return nothing, whether or not the key survives. The search was answering a
different question from the one being asked.

## What a read-only byte scan of every virtual disk found

Every `.vdi`, `.vhd`, `.vmdk` and `.qcow2` on this host was opened read only and
searched for the directory and file names Tor uses. No disk was mounted,
attached, modified or copied; `Veltris-L19-Disposable` and the other VMs were not
started. One disk answers:

```
Veltris-Debian13/Snapshots/{08f7f0fe-e532-4c46-ba37-569f61a0f94e}.vdi
  veltris-bootstrap        2579
  hs_ed25519_secret_key      46
  hs_ed25519_public_key      13
  veltris-onion-record      502
```

12,960,399,360 bytes, last written **2026-12-05 04:30:18 +0300** -- the hour the
bootstrap was shut down. Three other `Veltris-Debian13` disks mention
`veltris-bootstrap` in passing (16, 13 and 11 lines) and hold no key-file names.

A filename is not key material, so the disk was then asked the only question that
settles it -- whether Tor's secret-key **file format** is present:

```
'ed25519v1-secret: type0'   6 occurrences
'ed25519v1-public: type0'   4 occurrences
```

That is the 32-byte header of `hs_ed25519_secret_key` itself. The key bytes are
physically on this disk. **Nothing was read out, decoded, printed or copied: the
evidence above is a count, which is why it can be written down here.**

## It is the right service

The disk carries several v3 addresses, some of them obvious fixtures
(`aaaa…m2dqd`, `bbbb…`). One is attributable to Veltris three ways:

* in the record format `setup-onion.sh` writes --
  `address   g4nddfctuj2qzzag6owlw5vvrnumpjakbsh7zc6tqeywmu3qielufkqd.onion`;
* on **both** of the two virtual ports that script maps and no others --
  `…onion:29444` (18 lines) and `…onion:29445` (16 lines);
* 43 occurrences in total, against 4 and 2 for the other non-fixture addresses.

So the public-testnet bootstrap identity is

> `g4nddfctuj2qzzag6owlw5vvrnumpjakbsh7zc6tqeywmu3qielufkqd.onion`

which is public information and appears here for exactly that reason: it is what
a recovered key must be checked against.

## What is still unproven

The disk holds **six** secret-key headers and at least three real onion
addresses, so the count alone does not say that one of those six belongs to
*this* service. Proving it means reading the candidate key, deriving its public
key and comparing that against the address above -- an extraction, inside an
isolated environment, with the result never printed. That has not been
authorized and has not been done.

Until it is, the honest status is **recoverable with high confidence, not yet
recovered**. The difference matters: a relaunch plan that assumes recovery and
discovers otherwise at the ceremony is worse than one that waits for the check.

## Proposed recovery, for approval

Nothing below has been done.

1. **Copy, never touch.** `VBoxManage clonemedium --format RAW` the snapshot to
   a separate working file, or attach the `.vdi` read-only to a scratch guest.
   The original stays at its 2026-12-05 mtime, as it is now.
2. **Extract in isolation.** Mount the copy read-only, offline. Take
   `/var/lib/tor/veltris-bootstrap/{hostname,hs_ed25519_secret_key,hs_ed25519_public_key}`
   and `/home/veltris/veltris-onion-record.txt`.
3. **Verify without disclosing.** Derive the onion address from the public key
   and compare it to the address above; compare the three files against the
   `sha256sum` lines the record file already holds -- the record was written at
   provisioning time precisely so a later copy could be checked against it. Report
   match or mismatch. Report no bytes.
4. **Then back it up**, which is the step whose absence caused this. Offline,
   encrypted, two media, custody recorded alongside the A-3a signing key -- and
   `setup-onion.sh` amended, because a script that refuses to copy the key is
   correct about hygiene and is the reason there was nothing to restore from.
5. **Only then** decide whether the testnet relaunches, which is a separate
   authorization and not implied by any of this.

## What this changes

A relaunch can keep the published identity. The seed in the public issues stays
correct, participants need no new address, and the "new identity, corrected
seed" transition that was drafted on 2026-12-14 is not needed unless step 3
fails. That draft is kept, unpublished, as the fallback.

## The lesson worth keeping

Absence of evidence was reported as evidence of absence, and a search was run
where the thing could not have been. A key inside a guest is not on the host; a
terminated VM is not an erased disk. The check that settled it -- counting a file
format's magic bytes -- discloses nothing and took one command.
