# Deployment artifacts — economic testnet

**Phase 126, milestone 4.** Everything needed to put `veltris-node`,
`veltris-faucet`, and `veltris-ops` on a host and keep them there.

Prose lives in [Deployment-Guide.md](../../docs/testnet/Deployment-Guide.md) and
[Infrastructure-Requirements.md](../../docs/testnet/Infrastructure-Requirements.md).
This file says what is here and, more importantly, what was actually run.

---

## Not the same thing as `deploy/` above this directory

The files in the parent directory — `veltris-node.service`, `start-node.ps1`,
`beta-seed-*`, `docker-compose.yml` — target the **legacy** stack: the `node`
binary, ports 9700/9800/9801, `--network testnet`. They are untouched and still
work for what they were written for.

Everything in **this** directory targets the current economic stack:
`veltris-node`, ports 28444/28445/28446, `veltris-private-testnet-1`. The two do
not interoperate and the names are similar enough to be worth this paragraph.

---

## What is here

```
config/     node.seed.toml  node.community.toml  node.miner.toml  faucet.toml
windows/    install-node.ps1  service-node.ps1  firewall-node.ps1
            upgrade-node.ps1  verify-deployment.ps1
linux/      install-node.sh  verify-deployment.sh  veltris-node.service
            veltris-faucet.service  veltris-node.logrotate  veltris-nftables.conf
```

The configuration profiles are shared: both installers read the same files, so a
Windows node and a Linux node deployed from the same profile are configured
identically apart from paths.

---

## Validation status, stated exactly

| | |
|---|---|
| **Windows** | **Executed.** Install, service registration, start, health check, upgrade, rollback, and uninstall were all run against real nodes on Windows 11. Three defects were found that way and fixed — see below. |
| **Linux** | **Never executed.** This phase had one host and it runs Windows. The files are reviewed translations of the Windows behaviour, written against the systemd, logrotate, and nftables documentation. Expect to fix something. |

Two Windows steps could not be exercised here because the validation account had
no Administrator rights, and they are marked in the scripts themselves:

- `service-node.ps1 -Trigger AtStartup` — a boot trigger is a machine-level
  registration. The **refusal** path was validated (it reports exactly what is
  needed); the successful registration was not. `-Trigger AtLogOn`, which needs
  no elevation, was validated end to end.
- `firewall-node.ps1 -Action Allow` / `-Action Remove`. `-Action Audit` is
  read-only, needs no elevation, and was validated.

### What running them found

Three things, none of which reading the scripts would have caught:

1. **The scheduled task ran nothing.** `cmd /c` deletes the first quote in its
   argument and the last quote anywhere in the string, which broke the
   redirection. The task sat at `Ready`, `LastTaskResult 1`, and an empty log —
   installed, scheduled, and running no node.
2. **Stopping the task left the node running.** The task's process is `cmd.exe`;
   `Stop-ScheduledTask` killed that and orphaned `veltris-node.exe`, still
   holding the data directory's single-writer lock. Both scripts now terminate
   the node process for that specific directory as well.
3. **A failed registration reported success.** `Register-ScheduledTask` can fail
   through a channel that does not stop the script. It is now checked by asking
   Windows whether the task exists.

---

## The shortest path

```powershell
.\windows\install-node.ps1     -Dir C:\veltris\node -WalletEncryption none -Peers "seed1:28444","seed2:28444"
.\windows\service-node.ps1     -Action Install -Dir C:\veltris\node    # elevated
.\windows\firewall-node.ps1    -Action Allow                           # elevated, seeds only
.\windows\verify-deployment.ps1 -Dir C:\veltris\node
```

```bash
sudo ./linux/install-node.sh --binary ./veltris-node --wallet-encryption none --peers seed1:28444,seed2:28444
sudo install -m 0644 linux/veltris-node.service /etc/systemd/system/
sudo systemctl daemon-reload && sudo systemctl enable --now veltris-node
./linux/verify-deployment.sh --dir /var/lib/veltris
```

`verify-deployment` is the step that is not optional. Files existing is not a
deployment; a node answering `/health` with the version you expect is.
