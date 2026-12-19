# Cleanup record — four verified-disposable files, 2026-12-15

Approved by the operator on 2026-12-15 (Decision 1): delete ONLY these four.
Recorded here BEFORE deletion. No `git clean`, no wildcard, no recursion.

| # | filename (bytes shown escaped) | size | sha256 | classification |
|---|---|---|---|---|
| 1 | ` , ` | 0 | `e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855` | empty; a stray redirect, 2026-12-14 |
| 2 | ` e r s U s e r V e l t r i s 357 200 276 ` | 16496 | `fee9302f0b2536657f06b57678f5e343bf5964371b5324dc52d8ca904d62dada` | ANSI-coloured `git diff` of `cuda/veltrishash.cu`, 2026-10-11; content already committed |
| 3 | ` g p u - o p t i m i z a t i o n - b a s e l i n e 357 200 242 ` | 16653 | `6df37ba28ad637b76417ea3e55e48aa10b304920c8fc858977b4ac6ba4e37b36` | the `less` help screen |
| 4 | ` s i n g r e q u i r e d f i l e 357 200 272 $ f i l e 357 200 242 ` | 16653 | `6df37ba28ad637b76417ea3e55e48aa10b304920c8fc858977b4ac6ba4e37b36` | **byte-identical to #3**; the `less` help screen |

## Provenance

All four are redirect accidents, not content. The unprintable trailing bytes
(`U+F03E`, `U+F022`, `U+F03A`) are Private Use Area codepoints — what a shell
produced when a `>` or `"` was consumed as part of a filename instead of as an
operator. I reproduced the same class of fault in this cycle by handing
`cmd.exe /c` an unquoted Windows path, which logged a bare shell prompt to a
file.

#2's content was checked against the tree rather than assumed stale: the diff it
captured is present in `cuda/veltrishash.cu` today
(`veltris_hash_from_seed_device` appears 4×, `#include <mutex>` once). Nothing in
it is unique to the file.

#3 and #4 share one digest, so #4 holds no information #3 does not.

## Deletion scope — what was NOT removed

Named explicitly so the scope is auditable rather than inferred:

| kept | why |
|---|---|
| `docs/launch/rehearsal-2026-10-14/` and `…-integrated/` | 12 files, 86 KB of launch-rehearsal evidence: seed/alice/bob logs, a binary digest, the rehearsal-only diff. Untracked, and `Public-Testnet-Launch-Plan.md:159` records that rehearsal as step 7 without linking the directory — so this is its only evidence. |
| `cuda/device_check.cu` (641 B) | a real CUDA device-capability diagnostic |
| `cuda/seed_hash_check.cu` (739 B) | a real seed-hash vector checker |
| every frozen review package, snapshot, virtual disk, chain store | untouched; the VM disks were opened read-only this cycle and their mtimes re-checked afterwards |
| every other untracked file | not approved, not touched |

## Method

Four `rm` calls, each naming one literal path. No `git clean`, no glob, no `-r`,
no `find -delete`.
