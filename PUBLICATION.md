# How this repository was produced, and what it is not

This repository is **source published for independent review**. It is not a
release, and nothing here has been audited by a third party.

## What was published

A screened snapshot of the project's private development tree. It was exported
from a single commit, checked by five automated screens, packaged, and committed
here as **one initial commit with no prior history**.

| | |
|---|---|
| screened files | 1,065 |
| byte-identical to the screened candidate | **1,053** |
| changed for publication | 12 |
| added by publication | 1 (this file) |
| screened candidate tree digest | `3bcb9b674ddc2db652c2e07aefc76ce42e339d9fcb1e31105b28d3b419a35926` |
| screened candidate archive | `eb776ea0ad47c0e359c722c55acfbdd2f22e3575b9d7ab187dd0988c8c478f21` |
| sanitized | **no** — byte-faithful to the commit it was exported from |

Every other file is byte-for-byte what the screens examined. Clone with
`core.autocrlf=false` to get those bytes back; with Git's Windows default the
checkout rewrites line endings and the digests will not match.

"Sanitized: no" is deliberate. Every privacy correction was made **in the source
commit**, not during export, so this tree is reproducible from that commit
rather than being a rewritten copy of it.

### The twelve changes, in full

**Ten are the repository URL.** The candidate was built naming
`github.com/Veltris-Lab/Veltris`, which is the project's *private* repository.
Those ten files now name this public one. Affected: `.github/ISSUE_TEMPLATE/config.yml`,
`CHANGELOG.md`, `deploy/testnet/linux/veltris-faucet.service`,
`deploy/testnet/linux/veltris-node.service`, `docs/Getting-Started.md`,
`docs/release/Community-Audit-Proposal-2026-12-17.md`,
`docs/release/Public-Repository-Candidate-2026-12-17.md`,
`docs/release/audit-candidate/09-Auditor-Handoff.md`,
`docs/release/mainnet-readiness/01-Audit-Package-Specification.md`,
`scripts/package-testnet.sh`.

**Two are corrections to statements that were no longer true.**

- `README.md` said the public testnet was "not launched yet" and "is being
  prepared". That was false: `veltris-public-testnet-1` was started and has
  since been stopped. The claim was removed rather than published. A fuller
  record of that network's operational history is prepared and will be
  published separately; this file does not stand in for it.
- `SECURITY.md` said the repository was private and that no confidential
  reporting channel existed. Both changed at publication, and private
  vulnerability reporting is now enabled.

No file was added, removed or renamed apart from this one.

## What was screened, and what the screens do not prove

Five checks, all passing:

| check | result |
|---|---|
| forbidden files | no wallet, key, node-data, log or build-output file names |
| executables | no ELF, PE or Mach-O files |
| private keys | no private-key contents; 2 reviewed exceptions in 1 file |
| placeholders | none left |
| identity scan | 1,065 files clean; 6 reviewed exceptions in 5 files |

The eight reviewed exceptions are narrow: each is keyed to the digest of one
specific line, or for a binary finding one specific file's contents. No
directory, extension or whole file is exempt. They exist because a test that
proves a detector works has to contain the thing it detects.

**These screens look for secrets and host identity. They say nothing about
whether the code is correct or secure.** That is what review is for.

## Current status — read this before drawing conclusions

- **No third-party security audit has been performed.** The project's own
  mainnet criterion for that (M-11) is **not complete**, and publishing source
  does not complete it. Public source is not an audit.
- **The last full library test run was not clean: 2,191 passed, 2 failed.**
  The two failures are `econ_node::tests::five_nodes_synchronize` and
  `econ_node::tests::sq783_a_legacy_operation_record_does_not_outrank_a_tombstone`.
  Both passed when re-run in isolation, which is evidence of intermittency and
  not of a clean suite. They are open.
- **Two build-provenance checks cannot run: BP401 and BP411 fail** because the
  reference rebuild outputs they compare against do not exist on the build host.
  That suite reports 42 passed, 2 failed. These are unavailable, not passing.
- **There is no mainnet.** No release binaries are published here, nothing is
  signed, and no network is being started by this publication.
- Known limitations are recorded in the repository rather than omitted. See
  [KNOWN-LIMITATIONS.md](KNOWN-LIMITATIONS.md) and the review programme below.

## Reviewing this code

Start with **[docs/review/Reviewer-Onboarding.md](docs/review/Reviewer-Onboarding.md)**,
then **[docs/review/Community-Review-Program.md](docs/review/Community-Review-Program.md)**.
They define the review tracks, what counts as a finding, the severity method
agreed before any finding was received, and the conflict-of-interest rules.

Report vulnerabilities privately — see **[SECURITY.md](SECURITY.md)**. Please do
not open a public issue for a security problem.

**Nothing is offered in exchange for review**: no payment, no bounty, no tokens,
no allocation, and no promise of any. Reviewers are credited by name if they
want to be.
