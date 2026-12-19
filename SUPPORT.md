# Getting Support

Veltris is experimental, community-driven, pre-release software. Here's where
to go for help.

## Before asking

1. Read the **[documentation index](docs/README.md)** — most questions are
   answered there.
2. Check **[docs/FAQ.md](docs/FAQ.md)** and
   **[docs/Troubleshooting.md](docs/Troubleshooting.md)**.
3. Run `veltris-node check --dir <your data directory>`, and see
   [docs/testnet/Troubleshooting.md](docs/testnet/Troubleshooting.md). (The
   prototype stack's `node` has its own [Troubleshooting](docs/Troubleshooting.md).)
4. Search existing **Issues** (and **Discussions**, if the repository has them
   enabled) — someone may have hit it too.

## Where to ask

| I want to… | Go to |
|---|---|
| Ask a question / get help | GitHub **Discussions** if enabled (categories in [docs/Community.md](docs/Community.md)); otherwise an issue |
| Report a reproducible bug | GitHub **Issues** → *Bug report* |
| Request a feature | GitHub **Issues** → *Feature request* |
| Report a performance regression | GitHub **Issues** → *Performance regression* |
| Fix or improve docs | GitHub **Issues** → *Documentation*, or open a PR |
| Report a **security vulnerability** | **Privately** — see [SECURITY.md](SECURITY.md). **Not** a public issue. |

## Writing a good help request

Include:

- Your OS and how you installed Veltris (release binary / Docker / from source).
- The output of `veltris-node version`, and the commit you built from
  (`git rev-parse --short HEAD`) if you built it yourself.
- The network (`veltris-node genesis` prints it).
- The exact command line you ran.
- Relevant log lines (`--log-file`), with any addresses redacted.
- **Never** paste `wallet.json`, private keys, or seed phrases.

## Response expectations

This is a volunteer project — help is best-effort, not guaranteed. Clear,
reproducible reports get answered fastest.
