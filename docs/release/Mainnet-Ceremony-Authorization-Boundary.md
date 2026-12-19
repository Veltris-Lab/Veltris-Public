# The mainnet genesis ceremony authorization boundary

**Status: the boundary, and the mechanism that enforces it. No mainnet ceremony
is authorized by this document.** Written 2026-12-12 under the Cycle 28
operator decision. It changes no consensus, supply, PoW or economic parameter.

---

## 0. The problem this resolves

Two reviewed artifacts disagreed about whether `veltris-ops genesis-grind`
may run against `veltris-mainnet`.

* [Genesis-Ceremony.md](Genesis-Ceremony.md) §2 precondition **C-2** records,
  as a *met* precondition, that the ceremony commands "accept only
  `veltris-public-testnet-1` ... and refuse any network whose genesis is
  pinned, frozen, or carries an allocation."
* Cycle 8 B-1 widened `ceremony::check_profile` to admit
  `GenesisSource::FrozenLaunch` alongside `Ceremony`, on the stated reasoning
  that mainnet's genesis is "the same shape -- three launch values that must
  all be set" and is handled more strictly by the frozen
  `build_from_descriptor`. That reasoning is sound about the *algorithm*.

The consequence was not in the algorithm. It was that C-2 stopped being true
while still being recorded as met, and the only thing still enforcing it was
one integration test — `genesis_ceremony_cli::every_other_network_is_refused_
by_both_commands`. When that test ran against the Cycle 8 source it did not
merely fail: the refusal it expected never came, so the assertion became a real
mainnet genesis grind at the 2^243 target and ran for **7 hours 25 minutes**
(16,000 nonces, one core) before failing. A control that silently converts into
seven hours of the exact operation it was meant to forbid is worse than no
control.

So the boundary below separates two things that Cycle 8 B-1 conflated: **the
ability to compute a mainnet genesis candidate**, which is reviewed and kept,
and **the authority to invoke it**, which did not exist and is created here.

---

## 1. The boundary

| network | `genesis-grind` | `genesis-verify` | why |
|---|---|---|---|
| `veltris-public-testnet-1` | permitted, ungated | permitted, ungated | C-2's intended subject. Its ceremony is complete (2026-11-01) and its genesis is published; grinding it reproduces a known public result and reveals nothing |
| `veltris-mainnet` | **refused unless an authorization record is presented and valid** | permitted | the algorithm is reviewed and kept; the authority to run it is what is gated |
| `veltris-private-testnet-1`, `devnet`, any other | refused, unchanged | refused, unchanged | `GenesisSource::Pinned` — a pinned genesis has no ceremony. Unchanged from Cycle 8 |

`genesis-verify` is deliberately **not** gated. §7.2 of
[Genesis-Ceremony.md](Genesis-Ceremony.md) requires that a third party can
verify a published candidate independently; a verification that needed the
operator's authorization would not be independent. Its cost is bounded by the
nonce the caller supplies, not by an open-ended search, so it is not the
expensive operation this boundary protects.

---

## 2. Why a flag cannot be the authorization

A command-line flag proves only that someone typed it. The failure
[Genesis-Ceremony.md](Genesis-Ceremony.md) §3 names as the one the ceremony is
most exposed to is "not a malicious operator but a tired one running the right
command against the wrong parameter" — and a tired operator types flags. A
flag is also the thing a script, a shell history entry, or a copied command
line carries forward unchanged.

So the flag `--ceremony-authorization <PATH>` **locates** the authorization. It
never **grants** it. What grants it is the content of the file, which must
restate the parameters of this specific ceremony and the people accountable for
it. Presenting the flag with no file, an unreadable file, or a file that does
not match the command is a refusal, not a prompt.

---

## 3. The authorization record

A UTF-8 text file. Blank lines and lines beginning `#` are ignored. Every field
below is required, `key = value`, one per line:

| field | requirement | the governance requirement it evidences |
|---|---|---|
| `network` | must equal the `--network` argument exactly | C-1/C-2: the ceremony's subject is named, not inferred |
| `timestamp` | must equal the `--timestamp` argument exactly | C-1: binds this authorization to *these* parameters. A record written for one launch timestamp cannot authorize another, so an old record cannot be replayed against new values |
| `operator` | non-empty | §3: the operator role |
| `witness` | non-empty, and **must differ from `operator`** | **C-6**: "Two people are present." This is the field the two-person rule reduces to in a file |
| `acknowledgement` | must equal, exactly: `I authorize an offline mainnet genesis candidate search. This pins no genesis.` | §1: states what the operation does and does not do, so the record cannot be mistaken for a launch authorization |

Any other key is an error rather than ignored — an unrecognized key is more
likely a misspelled required one than a comment.

### What the record is not

It is **not** a launch authorization. A genesis still enters the node only
through a reviewed change to the network profile
([Genesis-Ceremony.md](Genesis-Ceremony.md) §4). A valid record permits a
*search* whose output is a candidate; publishing or pinning that candidate is
governed entirely elsewhere and is untouched here.

It is **not** a substitute for the ceremony procedure. §5 of
Genesis-Ceremony.md still applies in full, including the commitment window, the
transcript, and independent verification. This record is a precondition check
the tool can perform, not the ceremony.

It is **not cryptographic proof of identity.** It is an accountability record
whose strength is that two named people must have written the exact parameters
down before any work begins. Raising it to a signed artifact is a reasonable
later step and would need the signing-key custody that is still open (A-3a);
the boundary is written so that strengthening the record's authenticity does not
change where the gate sits.

---

## 4. Fail-closed

The gate refuses, and refuses **before any hashing**, when any of these holds:

* no `--ceremony-authorization` was given;
* the path does not exist, is a directory, or cannot be read;
* the file is not valid UTF-8, or any line is not `key = value`;
* a required field is missing, empty, or duplicated;
* an unrecognized field is present;
* `network` or `timestamp` does not match the command's arguments;
* `witness` equals `operator`;
* `acknowledgement` is not the exact required sentence.

There is no partial success and no warning-and-continue path. The default state
of the system — no record present — is refusal.

---

## 5. Relationship to the open mainnet preconditions

This mechanism does not advance any mainnet gate. In particular it does not
satisfy, and must not be cited as satisfying:

* **C-4**, the host clock check, which is procedural and verified by people;
* **C-6** itself — the record evidences that two people were named, which is
  weaker than two people being present. The public-testnet ceremony's own
  record (LS-2′, 2026-11-01) notes **M8.3 witness/verifier was DEFERRED** and
  that ceremony ran single-operator. That gap is unchanged by this document;
* **M-22**'s operator and duration requirements;
* the signing-key custody question (A-3a).

A mainnet ceremony remains unauthorized. What has changed is only that
attempting one without a record now costs a refusal instead of seven hours.

---

## 6. Related

* [Genesis-Ceremony.md](Genesis-Ceremony.md) — the procedure, preconditions and
  transcript format. Authoritative; this document adds a precondition check and
  removes nothing.
* [Public-Testnet-Genesis-Ceremony.md](Public-Testnet-Genesis-Ceremony.md) —
  the completed public-testnet ceremony.
* `src/econ_node/ceremony.rs` — `CeremonyAuthorization`, and the Cycle 8 B-1
  comment on `check_profile` that this boundary reconciles.
* `tests/mainnet_ceremony_authorization.rs` — the enforcement tests, and the
  preserved historical C-2 test they replace.
