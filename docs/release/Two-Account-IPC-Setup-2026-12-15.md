# Two-account signing IPC — what is already closed, and the setup for what is not

**For approval. Nothing in §3 has been run.** This session is not elevated, so no
account can be created from here; and no existing account's password has been
read, reset, guessed or requested.

## 1. Three of the six acceptance criteria are already closed, with no second account

Mapping the required demonstrations against the 25 passing `win_sign_ipc` tests:

| # | required | state |
|---|---|---|
| 4 | **Requests with modified terms or replayed nonces fail** | **CLOSED.** Nine tests: `a_request_whose_digest_does_not_match_its_terms_is_refused`, `the_digest_changes_with_every_term`, `the_canonical_form_cannot_be_confused_by_a_value_containing_a_separator`, `the_same_nonce_is_refused_the_second_time`, `expired_terms_are_refused`, `a_nonce_with_a_line_break_is_refused_rather_than_escaped`, `the_nonce_is_durable_before_the_authorizer_runs`, `a_declined_authorization_still_leaves_the_nonce_burnt`, `the_ledger_survives_a_restart`. None of these needs two principals: a replayed nonce is refused by the ledger regardless of who replays it. |
| 5 | **No same-account signing fallback** | **CLOSED.** `create_refuses_to_authorize_its_own_account` and `there_is_no_way_to_build_a_server_without_naming_a_principal`. The second is the stronger one: the only constructor takes a requester SID, so there is no code path that *could* fall back — the absence is structural, not a check that might be skipped. |
| 6 | **Abrupt disconnection fails closed** | **CLOSED.** `a_requester_that_dies_mid_request_authorizes_nothing` and `a_signer_that_is_gone_gives_the_requester_an_error_not_a_signature`. The first found a real defect this cycle: `ConnectNamedPipe` returning `ERROR_NO_DATA`/`ERROR_BROKEN_PIPE` was propagating as an error rather than a refusal. Fixed in the server, not the test. |

The three that remain need a live connection, and only in their cross-account form:

| # | required | what exists | what is missing |
|---|---|---|---|
| 1 | Authorized principal can connect | `the_kernel_grants_the_authorized_requester_access_to_the_pipe` — Windows' own ACL evaluator says the authorized SID has non-zero access | no `CreateFile` from a process actually owned by that principal |
| 2 | Unauthorized principal rejected **by Windows** | `the_kernel_grants_a_third_principal_nothing_on_the_pipe` — the evaluator returns **exactly 0**, with a control proving 0 means *denied* and not *unevaluable* | the rejection is computed from the ACL, not observed as a failed open |
| 3 | Kernel-reported caller SID matches the intended principal | `the_kernel_names_the_caller_and_the_name_is_this_account` — the SID is read from the kernel, not from the message | it has only ever been read for *this* account, so a bug that returned "the server's own SID" would pass |

**Criterion 3 is the one the ACL evaluator cannot stand in for**, and it is the
most important of the three. The other two ask whether the door is locked, which
the evaluator answers. Three asks whether the server correctly reports *who came
through it* — and a server that always reported its own identity would satisfy
every test now passing.

## 2. One change this needed, and why it is not scope creep

`Sid::from_sid_string` has been added — the symmetric inverse of the existing
`to_sid_string`, cross-checked against `CreateWellKnownSid` rather than against
itself.

It is **necessary rather than convenient**. Before it, the authorized requester
could only ever be a SID obtained programmatically inside the same process, so an
operator could not name one in a configuration file and **the signing boundary had
no deployable form at all**. The two-account test cannot be written without it
either: the signer must authorize a principal it learns about as text.

Like the rest of the module it performs **no account-name lookup**. `DESKTOP\alice`
is refused, not resolved, because resolving a name can reach a domain controller —
a network call on a path whose entire purpose is to decide trust locally. A test
asserts that six name-shaped inputs are all refused, and another that four
malformed SID strings error rather than quietly yielding a broad principal, which
is the failure that would authorize the world.

## 3. The setup procedure — **requires elevation, awaiting approval**

Run from an **elevated** PowerShell. Replace `<PASSWORD-A>` and `<PASSWORD-B>`
with values **you choose**; do not paste them into a session with me, and do not
reuse a password from any real account.

### 3.1 Create two disposable accounts

```powershell
New-LocalUser -Name "vtest-signer" -Password (Read-Host -AsSecureString "Password A") -AccountNeverExpires -UserMayNotChangePassword
```

```powershell
New-LocalUser -Name "vtest-requester" -Password (Read-Host -AsSecureString "Password B") -AccountNeverExpires -UserMayNotChangePassword
```

Neither is added to any group beyond the default `Users`. **Do not add either to
Administrators** — an elevated requester can take ownership of the pipe and the
test would prove nothing.

### 3.2 Record each account's SID

```powershell
(Get-LocalUser vtest-signer).Sid.Value; (Get-LocalUser vtest-requester).Sid.Value
```

These are not secrets; they are the values the test needs. A SID is safe to paste
back to me, unlike a password.

### 3.3 Give both accounts the build

Each account needs read and execute on the test binary and a writable scratch
directory of its own. Build once as yourself, then grant:

These commands take the checkout path from `$REPO`, so nothing below names a
particular machine or account. Set it once in each shell, to wherever this
repository is checked out:

```powershell
$REPO = (Resolve-Path .).Path   # run from the repository root
```

```powershell
icacls "$REPO\target\debug" /grant "vtest-signer:(OI)(CI)RX" "vtest-requester:(OI)(CI)RX" /T
```

```powershell
New-Item -ItemType Directory -Force "C:\vtest\signer", "C:\vtest\requester" | Out-Null; icacls "C:\vtest\signer" /grant "vtest-signer:(OI)(CI)F"; icacls "C:\vtest\requester" /grant "vtest-requester:(OI)(CI)F"
```

### 3.4 Run the two halves

Two consoles. In each, `runas` prompts for that account's password, which **you**
type — it is never stored, never passed on a command line, and never seen here.
Do **not** use `/savecred`: it caches the credential for every later `runas`.

Signer first, so the pipe exists before the requester connects:

```powershell
runas /user:vtest-signer "cmd /k cd /d C:\vtest\signer && set VELTRIS_IPC_ROLE=signer && set VELTRIS_IPC_PIPE=veltris-twoacct-test && set VELTRIS_IPC_PEER_SID=<requester SID from 3.2> && $REPO\target\debug\veltris-sign-ipc-harness.exe"
```

Then the requester:

```powershell
runas /user:vtest-requester "cmd /k cd /d C:\vtest\requester && set VELTRIS_IPC_ROLE=requester && set VELTRIS_IPC_PIPE=veltris-twoacct-test && $REPO\target\debug\veltris-sign-ipc-harness.exe"
```

The harness binary named above **does not exist yet**. It is the one piece of
work this procedure still needs, and it is small: a single `main` that reads
`VELTRIS_IPC_ROLE` and calls either `SigningServer::create` + `serve_one` or
`request_authorization`, printing a verdict. I have not written it, because
writing it is only worth doing once the accounts it targets are approved.

### 3.5 What each run must print

* **Signer** — the connecting client's SID, read from the kernel, and whether it
  `same_principal` the SID in `VELTRIS_IPC_PEER_SID`. **This is criterion 3**, and
  it is the assertion the single-account tests cannot make: it must print the
  *requester's* SID, not the signer's own.
* **Requester** — an authorization for terms it chose, with a digest matching
  those terms.
* **Third run, the negative** — the same requester command as a **third** account
  (or as your own `User` account, which is not the authorized principal) must fail
  at `CreateFile` with `ERROR_ACCESS_DENIED` (5). **Criterion 2, observed rather
  than computed.** A failure anywhere later than `CreateFile` is a different
  result and must be recorded as such: it would mean the kernel let the connection
  through and something in our code refused it, which is a weaker boundary than
  the one being claimed.
* **Fourth run, the replay** — the requester repeating its first nonce must be
  refused, now across a real account boundary rather than within one process.

### 3.6 Teardown

```powershell
Remove-LocalUser vtest-signer; Remove-LocalUser vtest-requester; Remove-Item -Recurse -Force C:\vtest
```

```powershell
icacls "$REPO\target\debug" /remove "vtest-signer" "vtest-requester" /T
```

Removing the accounts leaves their SIDs orphaned in any ACL that still names one,
which is why the `icacls /remove` runs too — an orphaned SID in a DACL is a
future reviewer's half-hour.

## 4. Limitations that remain even after a successful run

* It proves the boundary **between two local accounts on one machine**. It says
  nothing about a service account, a domain principal, or a token with
  `SeDebugPrivilege` — which can open the pipe whatever the DACL says. That is not
  a defect to fix; it is the reason an operator must not run the requester
  elevated.
* **Participant signing stays disabled throughout.** The harness authorizes
  *terms*; it produces no signature over any real transaction and touches no
  wallet. Disposable fixtures only.
* A pass does **not** close M-14, which is about RPC authorization. This is the
  Windows signing trust boundary, a separate criterion.
