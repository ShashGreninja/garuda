# Issues

| ID | Issue | Owner | Status |
|---|---|---|---|
| I1 | The returned rate has no cache or freshness policy. | f04_exchangeratefetch | Open |
| I2 | The Uniswap API key is supplied through the caller's environment and requires deployment-secret handling. | f04_exchangeratefetch | Open |
| I3 | The provider currently supports only Sepolia ETH/USDC. | f04_exchangeratefetch | Open |
| I4 | `recurring` gained optional `method`, `deposit_cycles`, `align_days` and `skip_missed` (D4, policy engine D87). The pipeline should set `method: "batch_payer"` and the knobs when the user asks for the engine to pay from a deposit, and leave them out otherwise. | f01_pipeline | Open |
| I5 | Emit the D5 contract: every intent in PIPELINE-OUTPUT section 3 with its pydantic model (4.1), `requested_at`, meta 100-106, 200-202, 300-303 and 700-701 where known, `tags[]` suggestions, and `query context` given to the planner before it writes a request. Pass `derived` meta (4xx-6xx) through but never back into the model. | f01_pipeline | Open |
| I6 | Pentest the pipeline for prompt injection that reaches the host (files, processes, network), not only the payload. Run it unprivileged with no write access to its own code (root-owned install, policy-engine phase C) and consider landlock or seccomp. | f01_pipeline | Open |
| I7 | The launcher that starts the Python pipeline from `wallet` (policy engine I40), for `setgid` mode (policy engine D93). (a) Run `/opt/ef-pipeline/venv/bin/python -I` with a cleared environment (`env_clear`, then only what it needs, e.g. `LANG`, `HOME`, the Groq key): `-I` ignores `PYTHONPATH`, `PYTHONSTARTUP`, `PYTHONHOME`, the user site and the script's directory, which Python, unlike the dynamic loader, does not ignore in secure-exec mode. (b) Refuse to start unless the interpreter, the pipeline's code and every directory above them up to `/` are owned by root and not writable by group or other (check with `lstat` on each path component, after resolving symlinks). (c) The wallet drops `pe-clients` for good right after connecting (D93), so the pipeline never gets the group: it talks to the engine through the wallet, JSON lines on its stdin and stdout, with `query` lines relayed (policy engine D94, pipeline D6). | f01_pipeline | Open |

| I8 | Emit the `request` intent (PIPELINE-OUTPUT 3.6, D8): `create` with `wallet`, `counterparty`, `amount`; `mark_paid` and `cancel` with `id` from `query context`'s `requests`; and `status` section `requests`. Add `RequestOutput` (4.1) with the per-action field check. | f01_pipeline | Open |
