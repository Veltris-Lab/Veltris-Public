# Independent operator plan — M-22

## 0. What M-22 requires, verbatim

[Mainnet-Criteria.md:270](../../Mainnet-Criteria.md):

> **Public testnet run at scale** — The public testnet has run **≥90 consecutive
> days** with **≥10 independent operators**, surviving **at least one reorg, one
> upgrade, and one seed outage**

**Five obligations, not two.** The three survival events are routinely overlooked
and two of them must be *deliberately caused*:

| obligation | state | how it is satisfied |
|---|---|---|
| ≥90 consecutive days | **0** | elapsed time, cannot be compressed |
| ≥10 independent operators | **0** | recruitment |
| survive a **reorg** | not done | induce one deliberately and document recovery |
| survive an **upgrade** | not done | ship a version change across the live network |
| survive a **seed outage** | not done | take the seed down on purpose and confirm the network survives |

"Consecutive" is load-bearing: **an outage resets the clock.** The current outage is
precisely why the count stands at zero.

**The existing local VMs are not operators.** Six VM directories exist on this host
(`Veltris-Debian13`, `Veltris-L19-Disposable`, `veltris-m3b-deb13`,
`Veltris-Node-A`, `Veltris-Node-B`, `Veltris-Recover-TMP`) — note this is six, not
the seven cited in the directive. All are on one machine under one operator, so
their count toward M-22 is **zero**, and representing them otherwise would be
misrepresentation to prospective participants.

## 1. Minimum participant requirements

| resource | minimum | notes |
|---|---|---|
| CPU | 2 cores | validation is single-threaded in places |
| RAM | 4 GB | 2 GB is not sufficient with an index |
| disk | 20 GB free, **SSD** | chain plus four indexes; HDD latency causes sync timeouts |
| network | 10 Mbit, able to reach Tor | the network is Tor-only; no clearnet seeds |
| uptime | best-effort continuous | measured, see §5 |
| OS | Windows 10/11, or Debian 12/13 | **Windows evidence is far more mature; Linux is comparatively unverified, including five test targets that have never run** |

**Not required:** a public IP, port forwarding, or a static address — the service is
reached as an onion.

## 2. Download, verification and installation

1. Obtain the release archive and its detached signature from [ to be published ].
2. **Verify the signature before extracting**, with key `83ACBAA8E2C3BE91`,
   fingerprint confirmed out-of-band — not from the same page as the download.
3. Verify the SHA-256 manifest; confirm the entry count matches the published figure.
4. Extract into a fresh empty directory.
5. `veltris-node init --dir <data> --network public-testnet` writes the published
   seeds.
6. `veltris-node check --dir <data>` before first start.
7. Start, and confirm the genesis hash matches §4.

**Participants must not be asked to disable signature checks, run as administrator,
or add an antivirus exclusion.** If any of those is needed, the packaging is wrong
and is fixed before onboarding, not worked around.

## 3. Secure onboarding

1. Participant generates their own wallet locally. **The project never sees a
   private key, a seed phrase, or a wallet file.**
2. Participant publishes only their **node identity public key** and onion address.
3. Registration is signed by the node key, proving control without revealing it.
4. The project confirms receipt out-of-band.
5. **No participant is ever asked for a passphrase, private key or recovery phrase
   by anyone, for any reason.** This is stated in the onboarding document itself so
   a later social-engineering attempt contradicts something the participant has
   already read.
6. Testnet coins have no value and are not to be sold; stated explicitly.

## 4. Node identity and chain verification

Each participant confirms, and reports: chain id `0x564C5443`; genesis hash
`005f52bbf8b19404486ab415fa43616e3b496f3f2f0d60f99cb3fccfce05a0ab`, timestamp
`1793808250`, nonce `28`, target `2^248`; and their tip height and hash agree with
other participants at a stated time.

## 5. Uptime and synchronization evidence

| evidence | method | cadence |
|---|---|---|
| reachability | third-party probe of the onion, not self-reported | every 15 min |
| tip agreement | tip height and hash at a fixed UTC minute | hourly |
| version | reported node version | on change |
| outage | start, end, cause | per event |

**Self-reported uptime is not accepted alone.** It must be corroborated by an
external probe; the operator's own claim and the probe must both be recorded.

## 6. Distinguishing independent operators from VMs on one host

This is the criterion most easily gamed, including unintentionally. **No single
signal is sufficient; apply all and record the result per operator.**

| signal | what it shows | how it is defeated |
|---|---|---|
| distinct Tor circuits and guards | different network paths | a determined operator can vary guards |
| clock-skew fingerprint | distinct hardware clocks | VMs on one host often share a skew — **this is the strongest single signal** |
| latency distribution to a common probe | distinct physical paths | co-located VMs cluster tightly |
| outage correlation | independence of failures | **co-located nodes fail together — the most telling signal of all, and it needs time to observe** |
| self-declared operator identity | accountability | trivially falsified; used for attribution only |
| geographic diversity of the probe's view | distinct networks | VPNs |

**Decision rule, stated in advance so it cannot be bent later:** an operator counts
as independent when it shows a distinct clock-skew fingerprint **and** does not
correlate with another operator's outages over the observation window. Operators
failing either test are counted as **one** operator jointly. Borderline cases are
recorded as borderline and excluded from the ten, not argued into it.

**The project's own nodes never count**, however they are hosted.

## 7. Incident and outage reporting

Participants report: start time, duration, their version, what they observed, and
whether they recovered without intervention. The project publishes a running log.
A network-wide incident pauses — and may reset — the M-22 clock; that determination
is published with its reasoning.

## 8. The exact event that starts the M-22 clock

**The clock starts at the first UTC minute at which all of the following hold
simultaneously, and it is recorded publicly at that minute:**

1. The public testnet is reachable at its published onion address.
2. **At least ten operators judged independent by §6** are simultaneously synced to
   the same tip.
3. None of the ten is operated by the project.
4. Signed releases and the verification procedure are published.
5. Founder issuance is disclosed per the recovery plan §7.

**It does not start at:** the moment the service is restored; the moment the tenth
operator registers; or the moment ten nodes are merely reachable. It starts when ten
*independent* operators are simultaneously *synced* — and it **restarts from zero**
if the count falls below ten or the network has a consecutive-run-breaking outage.

**Consequence worth stating plainly: 90 days is the floor measured from that
minute, not from today.** With recruitment, the realistic earliest mainnet date is
well beyond 90 days from now, and the three survival events must fit inside the
window.
