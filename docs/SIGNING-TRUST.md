# Signing trust: why this node will not sign for you

If a node told you it "signs nothing for anyone", this is the document it sent
you to. It explains what was refused, why, and what your options are.

Nothing here is a setting you should change to make the refusal go away. On a
participant network there is no such setting, and that is the point.

## What happened

You asked a node to send a transaction. It answered something like:

> error: unauthorized: this node signs nothing for anyone: its `[wallet]` table
> has `signing = "disabled"`, or says nothing about signing on a network where
> that is what saying nothing means. The request is left unsigned and THE WALLET
> WAS NOT USED — no key was read, no passphrase was wanted, nothing was
> decrypted.

Two things in that message are worth reading twice.

**Your wallet was not touched.** The refusal happens before the wallet is
opened, before any key is read, and before a passphrase is asked for. If your
wallet is encrypted, you were not prompted, because there was never going to be
a signature at the end of it. The node decided it would not sign before it went
looking for anything to sign with.

**It is not a failure.** Nothing is broken, nothing is corrupt, and nothing was
queued for later. The node is working as intended.

## Why a node refuses

To sign on your behalf, a node has to be sure that the request came from you and
not from something else on the same computer. That assurance is what "signing
trust" means, and this build does not have a mechanism for it that holds up on a
participant network.

The mechanism it *does* have is called `same-account`: accept a signing request
if it arrives from a process running under the same operating-system account as
the node. That sounds like a check. It is not one.

On Windows, a process running as the same account can open the node process with
`PROCESS_ALL_ACCESS`. It can read the node's memory, and it can write a request
into the node's queue. No secret, no reply, and no claim of queue ownership can
distinguish such a process from you, because anything the node knows, that
process can read, and anything the node accepts from you, that process can send.

So `same-account` does not accept a *weaker* proof of who you are. It accepts
**none**. It is the absence of authentication with a name that sounds like its
presence.

The real replacement is a trusted-account separation: the signing half runs as a
different account from the part that takes requests, so that opening one does
not give you the other.

**It is built, it is not wired in, and it is Windows-only.**
`src/win_sign_ipc.rs` implements it over a named pipe that checks the caller's
Windows SID, and its 30 tests run and pass on hosted `windows-latest` — all 30
in run `52297328183`, where they cover an unauthorized principal being refused, a
nonce burnt even when authorization is declined, and a malformed SID being an
error rather than a silent "everyone". That is the component, tested, in this
build.

Since then the Linux half and the wiring have been written, and this section has
to say so without overstating it.

`src/econ_node/send_boundary.rs` is a Unix-domain socket listener that asks the
kernel who connected, through `SO_PEERCRED`, **before it reads a byte** from the
connection. `src/econ_node/send_attribution.rs` turns a Windows SID and a Unix
uid into the same value and hands both to one authorization decision, so the two
platforms do not have two rules. And the inference that did the damage -- "this
request is in my queue directory, therefore it is mine" -- has been withdrawn
rather than overridden: under `signing = "authenticated-boundary"` a request
found in the queue is REFUSED, because a directory's permissions say which
account may write there and say nothing at all about which process did.

One more thing had to exist, and it is the part that was missing from the
original plan. Knowing *which account* asked is not knowing that *a person*
asked. Any process running as an allow-listed account -- a compromised script, a
build step, a dependency's installer -- satisfies the socket and the
authorization rule completely, and on a node whose wallet is already unlocked
that is the whole distance to the key. So the node now prints the network,
destination, amount, fee, total and asking account on **its own controlling
terminal**, with a short confirmation code, and signs only when that code is
typed back there. A request whose fee is left to policy is refused outright,
because a total you cannot see is a total you cannot approve.

That last claim has a condition, and the condition is now enforced rather than
assumed. A process at the other end of a socket cannot reach the node's
`/dev/tty` -- unless it is running as the same account the node is, in which case
it can read the prompt, take the code and answer its own request. So the node
**refuses to start the boundary at all** if the authorized list names the account
the node itself runs as. That is a configuration refusal raised where the
operator starts the node, it names the account it found, and it says what to
change. `win_sign_ipc` has refused the same thing on Windows since cycle 28; the
two platforms now agree, which they did not before. The practical shape is the
obvious one: the node runs as the account that holds the key, and whoever asks
runs as somebody else.

**None of that is turned on in the build you are running, and this document is
not telling you how to turn it on.** `PARTICIPANT_SIGNING_ACCEPTED` is a source
constant, `false` here, and while it is false the node resolves
`authenticated-boundary` to `disabled` and refuses a configuration file that
asks for it. That constant is a constant precisely so that enabling it is a code
change a reviewer reads, not a flag an operator sets.

What is still missing is therefore not code. It is:

- **An independent human review of this boundary.** None has happened. Automated
  tests and AI-assisted review are not that, and this project does not treat
  them as that.
- **Evidence from a real operator at a real terminal.** The confirmation has
  been exercised by tests and by a scripted operator that reads the code off the
  prompt. Nobody has used it.
- **The Windows wiring.** The two denial-of-service shapes that used to be open
  in the named-pipe path are now closed: the reply flush and the read that has
  to precede identification are both bounded in time as well as in bytes, so a
  caller that never reads its reply, or that sends one byte and stops, no longer
  holds the single pipe instance. What is still missing is plainer than that --
  nothing routes a send request through that pipe. The component is ready and
  the wiring is not written, so this build does not offer
  `authenticated-boundary` on Windows at all.

So the sentence that matters is unchanged: **there is nothing for a participant
network to fall back to, and participant signing fails closed.** But the reason
has moved. It is no longer that the mechanism does not exist. It is that it has
not been accepted, and nobody outside this project has looked at it.
## Which networks sign, and which refuse

| Network | `signing` unset | `signing = "same-account"` |
| --- | --- | --- |
| `veltris-private-testnet-1` (development) | signs | signs |
| `veltris-public-testnet-1` (participants) | **refuses** | **refused at startup** |
| `veltris-mainnet` | **refuses** | **refused at startup** |
| any unrecognised network id | **refuses** | **refused at startup** |

The private testnet is the development network. No participant runs it, it is
where this project's own directories live, and it has a genesis premine so that
development fixtures have coins to move. What a developer's own machine does
with its own development chain is not a participant's security boundary, so the
rule there is unchanged.

Every other network fails closed. The public testnet is the participant network
and mainnet is the one that holds value; neither has the trusted-account
separation, and on neither is "whatever process wrote the file" an
authorization. An unrecognised network id refuses for a stronger reason: nothing
is known about it at all.

## Writing the key does not turn signing on

On a participant network, `signing = "same-account"` in `node.toml` does not
enable signing. **The node refuses to start.**

That is deliberate, and it is a change from an earlier build. Making an unset
key mean "disabled" was only a default, and a default is not a boundary: one
line in a configuration file turned it off again. Worse, the refusal message of
that build told people which line to write.

A configuration that is silently reinterpreted is a configuration the operator
still believes is in force. So an unsupported signing-trust configuration is
rejected outright rather than quietly downgraded — you will know that your
setting was not accepted, because the node will not run until you remove it.

To start the node again, delete the `signing` line from the `[wallet]` table.

## What you can still do

Everything that does not require this node to produce a signature:

- Run a node, follow the chain, and serve blocks and transactions to peers.
- Mine, where mining is supported on your network.
- Read balances and transaction history, and generate receiving addresses.
- Receive coins. Receiving needs no signature from you.
- Export a static snapshot of the chain for a viewer.

What you cannot do on a participant network is have this node sign a spend. If
you need to move coins on a participant network, you need a signer this build
does not yet ship.

## What would change this

Not a configuration flag, and not an assurance that the risk is acceptable. The
code described above exists and is tested; what it is waiting for is
**acceptance**, and acceptance here means an independent human review of the
boundary and of the confirmation, plus the Windows bounded-I/O work, plus the
owner deciding to change the constant as a separate decision from merging any of
it. Until then participant signing stays closed.
This is tracked as a mainnet requirement; it is not a defect to be reported.

## Related

- `KNOWN-LIMITATIONS.md` — what else this build does not do yet.
- `SECURITY.md` — how to report a security issue.
- `docs/release/Release-Authentication.md` — a separate subject: authenticating
  the *download*, not transactions.

### For a developer reading the refusal in the source

The code that produces these refusals used to cite `CYCLE-18-SIGNING-TRUST.md`
and `CYCLE-19-SIGNING-TRUST.md`. Those two documents are real, and they hold the
design rationale this page summarises — the three prerequisites for participant
signing, why the send queue's attribution rule has to be inverted before it can
be lifted, and the specification for replaying an already-signed journal while
new signing stays disabled. **They are not in this repository.** They were
written as deliverables of the cycle 18 and cycle 19 internal review packages
and are preserved there, unpublished, and this page is what shipped in their
place. If you are changing the signing boundary, this page is not enough: ask
for those two documents, because the prerequisites in them are the conditions
the change has to meet.
