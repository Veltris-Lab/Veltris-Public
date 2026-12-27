# `site/` — the visitor-facing pages

**NOT DEPLOYED. Publishing these is a separate decision and needs the owner's
authorization.** They are here to be read and corrected first.

## What is here

| File | What it is |
| --- | --- |
| `index.html` | the front page: what Veltris is, where it stands, how to run a node, the source, and how to take part |
| `chain/index.html` | the blockchain viewer — a snapshot, produced by `veltris-node export-static` |

`export-static` writes a second file, `chain/chain.json`, the same snapshot in
machine-readable form. **It is deliberately not tracked here.** This repository
refuses to commit any file named `chain.json`: `.gitignore` ignores the name,
and the hygiene job in CI *fails the build* if one is ever tracked, because
that is the name the node gives its own chain data. The exported snapshot is
not chain data and contains nothing private — `sq801` proves that — but the
scanner cannot tell the two apart by name, and narrowing a privacy control so
one convenient file can slip past it is how such controls stop working.

So `chain/` is regenerated at publish time rather than served from the tracked
tree. **Whoever deploys must run the command below first**, or the viewer page
will be published beside a `chain.json` that is not there, and its closing line
("the machine-readable form ... is chain.json beside this file") will be a lie.

## How the chain pages are produced

They are **not** written by hand. Regenerate them with the shipped command:

```sh
veltris-node export-static --dir <node directory> --out site/chain
```

`export-static` opens the chain read-only, writes two plain files, and serves
nothing. The copy committed here was exported on 2026-12-27 from a working
**copy** of the recovered public testnet; the preserved original chain data was
not touched. It reproduces the recorded network identity exactly:

```
network   veltris-public-testnet-1
genesis   005f52bbf8b19404486ab415fa43616e3b496f3f2f0d60f99cb3fccfce05a0ab
height    1
tip       00a316c1f3fb42fbef3b8514dbcf2eda35450648721418597c5843bd66a8e5d0
issued    100 VLTR
```

## Rules these pages are built to

* **No third-party request of any kind.** No script, no web font, no
  stylesheet from elsewhere, no analytics, no image from a CDN. Every byte is
  in this folder. The one external URL in `index.html` is the repository link
  in an `<a href>` — a navigation the reader chooses, not something the page
  fetches. Checked mechanically; a stylesheet served from somewhere else would
  mean a third party watching whoever reads a page about a
  privacy-respecting node.
* **Nothing about the computer that made them.** No wallet, no address, no
  peer list, no port, no file path, no hostname. `sq801` in
  `tests/public_release_cli.rs` asserts this against a real export.
* **A snapshot says it is a snapshot**, with the time it was taken, on its
  face.
* **An unavailable transaction body is never printed as zero transactions.**
  "body not stored here" and "0 transactions" are different facts.
* **Historical issuance and the emission schedule are separate numbers**, and
  the schedule's figures are read from `src/types.rs` and
  `src/econ_block.rs` — the code that mints — not from documentation.
* **No promise of profit, reward, allocation or airdrop**, and the absence of
  a mainnet is stated before anything else.

## Hosting, when it is authorized

Static files with no build step, so any free static host serves them as they
are: GitHub Pages from this directory needs no configuration. Nothing here
requires a server, a database, a certificate of its own, or a paid service,
and nothing exposes the developer's computer.

Refreshing the viewer after deployment means re-running `export-static` and
committing the two files. There is no live feed, deliberately: a live view
would mean a service to run, a port to expose, and an availability promise
this project cannot keep.
