# Issues

| ID | Issue | Owner | Status |
|---|---|---|---|
| I1 | The returned rate has no cache or freshness policy. | f04_exchangeratefetch | Open |
| I2 | The Uniswap API key is supplied through the caller's environment and requires deployment-secret handling. | f04_exchangeratefetch | Open |
| I3 | The provider currently supports only Sepolia ETH/USDC. | f04_exchangeratefetch | Open |
| I4 | `recurring` gained optional `method`, `deposit_cycles`, `align_days` and `skip_missed` (D4, policy engine D87). The pipeline should set `method: "batch_payer"` and the knobs when the user asks for the engine to pay from a deposit, and leave them out otherwise. | f01_pipeline | Open |
| I7 | The launcher that starts the Python pipeline from `wallet` (policy engine I40), for `setgid` mode (policy engine D93). (a) Run `/opt/ef-pipeline/venv/bin/python -I` with a cleared environment (`env_clear`, then only what it needs, e.g. `LANG`, `HOME`, the Groq key): `-I` ignores `PYTHONPATH`, `PYTHONSTARTUP`, `PYTHONHOME`, the user site and the script's directory, which Python, unlike the dynamic loader, does not ignore in secure-exec mode. (b) Refuse to start unless the interpreter, the pipeline's code and every directory above them up to `/` are owned by root and not writable by group or other (check with `lstat` on each path component, after resolving symlinks). (c) The wallet drops `pe-clients` for good right after connecting (D93), so the pipeline never gets the group: it talks to the engine through the wallet (JSON lines on a pipe), or is handed the wallet's connected socket as a file descriptor. Giving it the group instead means keeping the saved gid in the wallet and restoring it only to `exec` the checked path; that is a decision for the user. | f01_pipeline | Open |
