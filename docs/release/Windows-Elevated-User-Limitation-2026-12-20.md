# An elevated Windows account cannot create a Veltris wallet

Status: **OPEN product question.** Recorded here rather than worked around in
the product. Written 2026-12-20; the release workflow was brought under it on
2027-01-02.

`.github/workflows/ci.yml` and `.github/workflows/testnet-release.yml` both
cite this file. It existed in neither repository until 2027-01-02, which is its
own small defect of the kind this project keeps finding: a control that cites a
document nobody can read.

## What happens

`veltris-node init` creates the wallet. On Windows the wallet file is created by
`win_private::create_private_in`, which builds an owner-only security descriptor,
creates the file with it, and then **reads the result back** before returning it
(`src/win_private.rs`). The read-back is `require_owner_only`, whose decision is
`judge`, and `judge`'s second refusal is:

> its owner is not the account that created it

A file that fails any of `judge`'s refusals is deleted and the caller is told:

> `"wallet.vwlt.tmp"` was created but could not be shown to be readable only by
> you, so it was removed: *&lt;reason&gt;*

Nothing is written. An existing wallet is untouched (`econ_wallet_store.rs`,
`NotPrivate`, added 2026-12-02 from Codex finding B5 — before that the condition
printed a warning *after* the wallet had already been replaced).

## Why an administrator trips it

Windows assigns the owner of a newly created object to the **Administrators
group** rather than to the creating account when that account is a member of
Administrators. That is a platform default, not a Veltris decision. So for an
elevated session `owner_is_caller` is false, `judge` refuses, and the wallet is
not created.

This is not specific to CI. It applies on an owner's own machine to any elevated
PowerShell, and therefore to:

- `veltris-node init` directly;
- `deploy/testnet/windows/install-node.ps1`, which runs `init` (its header
  already states "Requires no elevation");
- `scripts/package-testnet.ps1`, which runs `init` to generate
  `node.toml.template`.

Recorded verbatim in run 52149274433, which is where it was first diagnosed.

## What is done about it

The control is correct and `init`'s semantics are not being changed to suit a
script, so every Windows job that needs a wallet runs as an **isolated,
non-elevated local account** — created in `Users` and nothing else, with a
generated password that is never printed or persisted, owning outright the TEMP
directory it works in:

| Where | Account | What runs as it |
| --- | --- | --- |
| `ci.yml` | `vxtest` | the compiled test binaries |
| `focused.yml` | `vxpack` | `package-testnet.ps1`, for the packaging probe |
| `testnet-release.yml` | `vxrel` | `package-testnet.ps1` and the Windows install smoke test |

`testnet-release.yml` ran its Windows packaging step as the runner's own
(administrator) account until 2027-01-02 and could not have succeeded; the
workflow was disabled while that was unresolved.

## What is NOT decided

Whether the wallet store should **accept** a file owned by the Administrators
group when the creating account is a member of it. Accepting it would mean every
administrator on the machine can read the wallet, which is the exposure the
control exists to prevent. No change has been made and none is proposed here.

## Consequences to state honestly

- The documented Windows install path requires no elevation, and that is a
  requirement rather than a convenience.
- Running the node as a **Windows service** is **NOT VERIFIED**: registering a
  service needs elevation, and a service registered that way runs as a machine
  account, which is the same ownership case `judge` refuses.
- A participant who opens an elevated prompt out of habit will be refused with
  the message above. The refusal is safe — it writes nothing — but it is not
  self-explanatory, and no work has been done to make it so.
