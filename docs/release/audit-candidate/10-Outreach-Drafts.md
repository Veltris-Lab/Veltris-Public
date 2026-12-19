# Outreach drafts — three firms, verified routes

**NOTHING HAS BEEN SENT.** These are drafts awaiting the owner's approval, for
the three firms the owner approved on 2026-12-17: Sigma Prime, Coinspect and
Trail of Bits.

**Four things in each draft are deliberately left as brackets and must be filled
in by the owner.** They are not guessed here and must not be: `[ name ]`,
`[ email ]`, `[ PGP fingerprint ]`, and `[ window ]` for the coordinated
disclosure period. A draft sent with a bracket still in it is wrong; a draft
sent with an invented value in it is worse.

**No attachment of any kind goes with a first message** — not the source
archive, not the Git bundle, not internal evidence, not keys, not VM material.
The archive goes only after a firm confirms interest and terms exist.

---

## 1. The routes, verified from each firm's own site on 2026-12-17

| firm | route | what the route is |
|---|---|---|
| **Sigma Prime** | `https://sigmaprime.io/contact/?service=Security%20Assessments` — and `contact@sigmaprime.io` for urgent contact | **their own web form**, which pre-selects the service when that query string is used. Fields: Project / Company Name\*, Contact Name\*, Contact Method\* (Email or Telegram), Email\*, "How Can We Help?" (choose **Security Assessments**), "How did you hear about us?" (optional), Additional information. Their page states a reply **within one business day**, by the chosen method |
| **Coinspect** | `https://www.coinspect.com/contact/` | **a web form only — they publish no email address.** Fields: Your name, Your email\*, "How can we help you?"\*. Note for the owner: the form posts to a **Google Forms** endpoint, so the message passes through Google. Keep the first message to what is in the draft below; it contains nothing private |
| **Trail of Bits** | `https://trailofbits.com/contact/` | **a web form**, with no published email address. For secure communications their page offers **SendSafely** and their **PGP key** at `https://trailofbits.com/documents/pubkey.txt`. Postal address on the page: 228 Park Ave S #80688, New York, NY 10003 |

**All three routes are web forms.** None of them accepts an attachment, which
suits a first approach exactly. The body text below is written to be pasted into
the free-text field of any of them.

## 2. What was verified about each firm, and what was not

* **Sigma Prime** — their contact page and site metadata confirm blockchain
  **protocol** audits as a named service and `contact@sigmaprime.io` as the
  contact address, Sydney, founded 2016. Their protocol-audit page's claims
  about consensus, networking and Rust protocol-layer code are recorded in
  [`06-Provider-Shortlist.md`](06-Provider-Shortlist.md). **Their consensus
  depth is proof-of-stake**; nothing claims PoW difficulty or emission work.
* **Coinspect** — their own site lists **"Blockchain Protocol Audit"** with
  "cryptography, consensus, economic incentives, denial-of-service, and
  architecture", and carries a **Zcash** testimonial from Electric Coin's CTO
  and a **Tari** testimonial about breaking down "a complicated piece of
  software". Operating since 2014. Their public material is **less specific
  about auditing a Rust node client as such**.
* **Trail of Bits** — now verified from **their own** service page, which the
  shortlist previously could not do. Their layer table reads, for **"Nodes and
  clients"**: *consensus assumptions, syncing, fork handling, RPC behavior,
  mempool behavior, P2P surfaces* — which is our areas 1, 6 and 7 almost
  verbatim. They name a separate **Cryptography** practice covering primitives,
  signatures and key management, brought in cross-practice. **Their blockchain
  page does not mention Rust once**, so the language question must be asked
  rather than assumed; the "Go, Rust and C++" characterization in the shortlist
  is third-party and remains unconfirmed.

---

## 3. The common body — identical for all three

Send the same text to every firm. Divergent descriptions are how a scope quietly
gets narrower with each reply. Each firm then gets **one** extra line, in §4.

The body is [`05-Auditor-Inquiry.md`](05-Auditor-Inquiry.md) in full: subject
line, what Veltris is, what we want audited, where we are, the three things a
firm should know before quoting, the **eight questions**, and the deliverables.
It is not duplicated here, so there is only one copy to keep correct.

For a web form, paste it from **"We are looking for an independent security
audit…"** to the end of the deliverables paragraph, and put the subject line in
the first field that will take it. Sign off with the bracketed contact block.

## 4. The one firm-specific line to add

Add this as the last line before the sign-off. It is the question that firm's
own material leaves open, and asking it is the point of a first approach.

**Sigma Prime** — add:

> One more, specific to your practice: your published consensus work is
> proof-of-stake. Are ASERT difficulty adjustment, chain-work head selection and
> a fixed-supply emission schedule inside your competence, or would you
> subcontract that part? A straight answer helps us more than a yes.

**Coinspect** — add:

> One more, specific to your practice: your protocol-audit scope names
> cryptography, consensus, economics and denial-of-service, which is four of our
> ten areas, and your Zcash and Tari work is the right register for a
> from-scratch chain. Could you point us to a **Rust node client** engagement —
> the node software itself, not contracts — so we can calibrate?

**Trail of Bits** — add:

> One more, specific to your practice: your "Nodes and clients" layer names
> consensus assumptions, fork handling, RPC and P2P surfaces, which is our areas
> 1, 6 and 7. Your blockchain page does not name a language. **Is a
> 209,000-line Rust node inside that practice**, and does your Cryptography
> practice take a custom hash function and an Argon2 / XChaCha20-Poly1305 wallet
> format as part of the same engagement?

---

## 5. Before any of this is sent

- [ ] Owner fills `[ name ]`, `[ email ]`, `[ PGP fingerprint ]` and `[ window ]`.
      If there is no PGP key yet, **remove the line** rather than invent a
      fingerprint; the same for the disclosure window.
- [ ] Owner confirms the three routes above are the ones to use.
- [ ] Owner re-reads the three "things you should know before quoting" — they
      disclose real weaknesses to a party under no agreement. That is deliberate
      and it is the owner's call, not this document's.
- [ ] Nothing is attached.
- [ ] Sent from an address the owner will monitor for a reply within one
      business day, which is what Sigma Prime's page promises.

Replies, when they come, go to [`07-Evidence-And-Access.md`](07-Evidence-And-Access.md)
§4 for what is released on day one, and to
[`09-Auditor-Handoff.md`](09-Auditor-Handoff.md) for what travels with the
archive once terms exist.
