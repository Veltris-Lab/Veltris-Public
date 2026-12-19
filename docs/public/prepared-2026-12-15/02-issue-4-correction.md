# Correction to public issue #4

**Prepared 2026-12-15. Published 2026-12-19 with the initial public commit. It was written to be published together with, or after, the
founder-mining disclosure — never before it.**

---

**CORRECTION — 2026-12-15**

This issue says the first block of the public testnet is there for whoever finds
it. **That has not been true since 2026-11-12.** Block 1 was mined that day by the
project founder, and the 100 VLTR subsidy went to an address the founder
controls. The full disclosure is published separately.

Two further corrections to what this issue leads a reader to expect:

* **The network is not running.** The bootstrap node was shut down on
  **2026-12-05** and nothing has served the public testnet since. The onion
  address this issue points at does not answer, and a node started against it
  today will find no peers and sit at the genesis block. The current status is
  published separately; a dated record of the shutdown is published with it.
* **Every block above height 1 is still unmined.** The chain is at height 1 and
  has been since 2026-11-12. There is nothing to catch up to and nothing was
  taken beyond the single block named above.

This issue is left open and uncorrected in its body, with this note at the top,
so the original text and the correction are both visible. Editing the original
to read as if it had always been right would be the wrong repair.

A revised schedule for restarting the testnet is published separately. Until
that restart happens, please do not leave a node running against the published
seed expecting it to synchronize — it cannot, and it is not your configuration.

---

### Notes for whoever posts this

* Post as a **comment**, do not edit the issue body. The point is that the
  original claim stays readable.
* Replace "published separately" with the real links once 01, 03, 04 and 05 are
  up. If any of them is not up yet, say "will be published" rather than
  "published" — the whole problem being corrected here is a document that said
  something that was not so.
* Do not close the issue. It is the thread people will come back to.
