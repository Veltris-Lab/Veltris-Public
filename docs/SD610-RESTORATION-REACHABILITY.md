# SD610 and the restoration candidate `d5095b62`

**Question asked:** before public network activation, can the exact restoration
configuration reach the publication path SD610 is about — including through
network-accessible interfaces and recovery operations — and is it enough that
mining is disabled?

**Answer, in one line:** the *path* is reached constantly, by `status` itself;
the *defect* needs a second concurrent producer of the same id and the same
kind, and no such producer exists in this configuration. Mining being disabled
has nothing to do with it either way.

Determined by reading `d5095b62332594dacc51aa318f55191405b8d425` directly, in
the prepared build tree, with a clean worktree. Not by reasoning from the
public branch, which now carries the correction.

---

## What the defect requires

Two producers must stage **at the same name at the same time**. With the defect,
the staging name is `<destination>.tmp`, so two producers collide only when they
publish the same *leaf* — that is, the same request id **and** the same kind
(`request`, `signed`, `result`, `op`, `tomb`). Two different ids never meet, and
nor do two different kinds of one id: `<id>.request.tmp` and `<id>.op.tmp` are
different names.

So the question is not "is the path reachable" — it is "can two things publish
one id-and-kind at one moment".

## The path is reached, routinely

`Queue::publish` → `write_atomic` is reached by **every** `status`, `address`
and `tx` invocation. Those go through `query::queue_query`
(`src/econ_node/query.rs:310`), which publishes `<id>.request` into the query
namespace, and the node answers by publishing `<id>.result`
(`process_status_queries`, `query.rs:529`).

The restoration acceptance runs `status` repeatedly. **Mining being disabled is
irrelevant**: the query namespace has nothing to do with mining, and nothing to
do with signing either — `status` is answered with no passphrase and no wallet
read. Anyone concluding "the bootstrap does not send, therefore the publication
path is dead" would be wrong, and that is the specific assumption the directive
warned against.

## Why a second concurrent producer does not exist

Four independent reasons, each sufficient on its own:

1. **No network-accessible interface publishes anything.** No method in
   `src/econ_rpc/` calls `queue_query`, `queue_request`, `Queue::open` or any
   publication method. The only production callers of either producer in the
   whole tree are two CLI sites — `econ_node_cli.rs:1081` (`queue_query`) and
   `econ_node_cli.rs:1927` (`queue_request`). The observer HTTP thread
   (`observe.rs:639`) and the sync worker (`sync.rs:1387`) are the node's only
   other threads and neither publishes. The AP1 ingress is refused in
   `NodeConfig::validate` before the profile is read, and is not built into the
   release feature set at all.

2. **Ids are 128 random bits.** `new_request_id` (`send.rs:3820`) fills 16 bytes
   from `OsRng`. Two independent producers choosing one id is a 2^-128 event,
   not an operational hazard.

3. **The node's rounds are serialized.** Both `process_send_requests`
   (`send.rs:6607`) and `process_status_queries` (`query.rs:529`) take
   `&mut self`, so every publication the node makes — answers, journals,
   operation markers, tombstones, and everything the **recovery** path
   republishes — is issued one at a time from one round. A recovery round and a
   live round cannot overlap, because they are the same loop.

4. **Two node processes cannot share a data directory.** The exclusive
   OS-held data-directory lock (`proc_lock.rs:125`) refuses the second one.

And the producers are not open to strangers: `queue_query` begins with
`check_account`, and the query and send directories are created `0700` and
re-verified on every call, so only the account that runs the node can write
into either.

## The limitation, recorded

What is established here is a **call-graph argument**, not a measurement. It
says that in this configuration nothing issues two concurrent publications of
one id and kind. It does **not** say the code is correct — it is not, and the
correction on `correction/sd610-staging-name` is what fixes it. The argument
stops holding the moment any of these changes:

- an RPC, AP1 or observer method that enqueues a request or an answer;
- any caller-supplied request id, which would remove reason 2;
- a concurrent or multi-threaded send round, which would remove reason 3;
- a second process — a faucet, a relay, a helper script — writing into the same
  send or query directory as the node.

Any one of those re-arms SD610 in a binary built from this commit.

## Disposition

- **The Linux build and the local restoration-specific acceptance proceed.**
  SD610 does not block them. It is not reachable in this configuration and the
  path it sits on is exercised safely.
- **SD610 is retained as a blocker for the affected wallet functionality.**
  A binary built from `d5095b62` must not be relied on for spending — the
  `queue_request` path — until the correction has been reviewed and applied to a
  candidate. The bootstrap node signs nothing (`[wallet] signing` is disabled,
  and on this network saying nothing means disabled), so this costs the
  restoration nothing.
- **The candidate is not modified.** `d5095b62`, the prepared source package and
  the artifact digests stay exactly as they are. Nothing from this correction is
  merged into them, and nothing in this document asks for a rebuild.

Two further defects found on the same hosted run are recorded here for
completeness, both present in `d5095b62`:

- **SQ706** — the listing-failure test seam existed only on the Windows
  `ids_of_kind`. The runtime behaviour was already correct on Linux
  (`read_dir(dir).map_err(..)?` propagates, which *is* the cycle-17
  correction); what was missing was any way for a Linux test to prove it. **No
  effect on the deployment.**
- **WT802** — the non-Windows `remove_stale_temp` returned a bare OS error where
  the Windows arm names the file. The node turns it into
  `WalletTempNotRemoved`, whose whole purpose is to send an operator to one
  specific file. **Affects diagnosability only**: a bootstrap refusing to start
  over a stale wallet temp would say "Is a directory (os error 21)" and not
  which object it meant. No data is at risk.
