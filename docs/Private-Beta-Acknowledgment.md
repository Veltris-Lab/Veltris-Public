# Private Beta Acknowledgment

> **Legacy — not the public mining release.** This page belongs to the earlier prototype stack or the
> closed private beta (`node`, `miner`, `pool`, `gpu-miner`, `wallet_gen`,
> the `devnet`, `beta` and SHA-256 `testnet` networks). Its instructions do
> not run or mine on the Veltris public testnet. To mine VLTR, follow
> [Mine VLTR](testnet/Mine-VLTR.md).

Every invited tester acknowledges the following **before** receiving the private
beta package or seed addresses. Acknowledgment is recorded by invitation label
only (see the coordinator's tester roster) — no personal data is required.

---

By participating in the Veltris (VLTR) private beta, I understand and agree that:

1. **Beta VLTR has no guaranteed value.** Beta coins are test-only tokens with
   no monetary value, no price, and no promise of any future value.

2. **Beta balances will be reset.** The beta chain may be wiped and restarted at
   any time. My beta balances can disappear without notice.

3. **Beta coins will not transfer to mainnet.** No beta balance is imported into
   any public testnet or mainnet. The public network will launch from a fresh
   genesis with no premine and no privileged key (see
   [Fair-Launch-Policy.md](Fair-Launch-Policy.md)).

4. **I generate and control my own keys.** I create my own wallet locally with
   `wallet_gen`, keep my private key secret, and never share it. No one in the
   beta will ever ask for it.

5. **The software is experimental.** It is a release candidate under active
   testing and may contain bugs.

6. **I may experience data loss or downtime.** Nodes may crash, chains may be
   reset, and data may be lost. I keep my own backups and expect interruptions.

7. **I will sanitize logs before sharing.** I remove IP addresses, user paths,
   and any wallet/key material from any log, screenshot, or report I submit
   (see [Beta-Telemetry-Privacy.md](Beta-Telemetry-Privacy.md)).

8. **I will not publicly redistribute the private package.** I do not share the
   binaries, seed addresses, or this material outside the beta without the
   coordinator's permission. The repository and release remain private.

---

### Recording acknowledgment (coordinator)

Mark "acknowledgment received: yes" against the tester's invitation label in the
roster. Suggested wording for the tester to send back through the private channel:

```
I, invitation label <beta-tester-NN>, acknowledge the Veltris Private Beta terms:
beta VLTR is test-only with no value, beta balances reset and never become
mainnet coins, I control my own keys, the software is experimental with possible
data loss/downtime, I will sanitize logs, and I will not publicly redistribute
the private package.
```

No wallet keys, wallet files, balances, or unnecessary personal information are
collected or stored.
