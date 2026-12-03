# Open work: Garuda for macOS and the `/garuda` agent flow

Status as of 2026-12-04, after the first real install on a Mac (Apple Silicon, macOS 27.2) from branch `MVP_harness_integration_mac`. The install ran from a local manifest built from the checkout; `/garuda pay …` from Claude Code then went through the MCP server, the wallet's auto-opened window, the approval card and the engine, and was sent on Sepolia.

## What was proven on a real Mac

| Area | Result |
|---|---|
| `installer-mac` system setup | `_policyengine` account and `pe-clients` group (`dscl`), LaunchDaemon, setgid `wallet` and `wallet-host` with the owner ACL, root-owned `/opt/ef-pipeline`, policy password, engine running |
| Wallet on macOS (D195) | Connects to `/usr/local/var/policy-engine/engine.sock`, runs the pipeline child, onboards a keystore |
| MCP server (`pipeline/mcp`) | Runs from the installed venv, connects to Claude Code at user scope |
| Opening the wallet window (pipeline D118) | Works with the installed wallet; the agent was allowed in the wallet and the payment approved on the card |
| `/garuda` skill | Writes, checks and submits the script; reports the outcome |

## 1. Installer bugs found on the Mac (fixed, not yet re-tested on a Mac)

| # | Bug | Effect | Fix | Issue |
|---|---|---|---|---|
| B1 | `ensureDir(sockDir)` used `MkdirAll` with mode 0750, so a missing `/usr/local/var` was created 0750 root:wheel | The wallet (setgid `pe-clients`, run by the owner) couldn't reach `engine.sock` | Missing parents are made 0755 (`mkParents`); only the socket folder is 0750 | policy-engine I60 |
| B2 | `nativeHost` → `ownerWrite` treated only `EEXIST` as "already there"; macOS privacy protection answers `EPERM` inside `~/Library/Application Support/Google/Chrome` unless the terminal has Full Disk Access | The install stopped at "Register the extension's native host" | `ownerWrite` looks a folder up before making it; `registerHosts` skips a browser on `EPERM`; the final screen names it and says to grant Full Disk Access and re-run. Replaces the local patch | policy-engine I61 |
| B3 | `put` (install.go) wrote over an existing file in place (`O_TRUNC`) on a re-run | macOS kept the old code signature for the vnode and killed the program on start (`python3.14 -m venv: signal: killed`) | Written to `<name>.garuda` and renamed over the old file, as `copyFile` does | policy-engine I62 |

Each has a regression unit test (`installer-mac/setup_test.go`, `install_test.go`). `go vet ./...` and `go test ./...` pass in `installer-mac` (Go 1.27.4). Still to do: a re-run of the install on a Mac without the workarounds (`/usr/local/var` absent, no Full Disk Access, an existing `/opt/ef-pipeline`).

## 2. The installer is not releasable yet

- **No real manifest.** The built-in one is a demo (placeholder URLs, zeroed hashes). The test used `installer-mac/local-release/manifest.local.json`, which points at `127.0.0.1` and is machine-specific.
- **The `pydeps` step depends on the owner's `uv`** (`/Users/<owner>/.local/bin/uv sync …`). A release needs a hash-checked wheel set or a bundled `uv`.
- **Python** came from uv's own python-build-standalone copy; a release should pin and host it.
- **Signing and notarization.** Locally built binaries run on the machine that built them; distributed ones need Apple signing and notarization or Gatekeeper blocks them.
- **Components never installed on a Mac:** injection and web models, Tesseract, LibreOffice (disk image path), the headless browser, Ollama and its models.
- **Never tested:** `garuda uninstall`, Intel Macs, a Mac without Homebrew, a managed Mac where Seatbelt is blocked.

## 3. Missing compared with the Linux installer (`MVP-garuda-installer`)

- Picking, making or importing the owner's `cast` keystore during the install and registering it with `wallet add-wallet` (f61be45d, D200). On the Mac the owner does it by hand on the wallet's first run.
- zkAPI (Maximum privacy): the Mac offers Regular and Enhanced only; the zkAPI client ships for Linux x86_64.
- Starting Ollama from the wallet and writing first model settings (3fb20baf).
- The download name taken from the manifest URL instead of a redirect (1c030cfc), needed once components are hosted on GitHub releases.

## 4. First-run problems the test hit

| Problem | What happened | Possible fix |
|---|---|---|
| "Tor · chain traffic" on without Tor | Every payment failed at preflight: `Tor isn't reachable at 127.0.0.1:9050` | Addressed in Garuda (policy-engine D209, as Linux D203): Regular, Enhanced (Tor) and Maximum levels; Garuda ships Tor and runs it as `_garudator`, and writes `torOff` for Regular. Compiles and passes `go test`; the bundle's layout was checked (16.0.3); not yet tried in a real install, and a release manifest needs the Tor entries |
| Agent requests need models picked | `submit_script` answered "the wallet's pipeline isn't running: pick models in the wallet's Preferences first", although an agent's script never calls the P-LLM or the Q-LLM | Let `pipe_ready` start the pipeline child for agent plans without models, after checking the child starts with no model settings (`wallet/src/main.rs` `agent_run`, D136) |
| A preflight failure reaches the agent as `denied` | The engine answered `preflight_failed`; the agent was told `denied` | Map engine and preflight failures to `error`, keep `denied` for the user's or the policy's no |
| Re-adding a wallet after an engine data reset | `writing /var/db/policy-engine/.foundry/keystores/savings: File exists` | The reset steps in SETUP.md should also remove the engine's keystore copies, or `add wallet` should say the name is taken by an old copy |
| No macOS steps for resetting the engine's data | SETUP.md level 3 has Linux paths only | Add the macOS version (`launchctl bootout`, `/var/db/policy-engine`, re-run Garuda) |

## 5. Agent setup is manual

- The MCP server was added with `claude mcp add --scope user ef-wallet -- /opt/ef-pipeline/venv/bin/python -I -m pipeline.mcp`, and the skill copied to `~/.claude/skills/garuda/`. Garuda should offer both (`docs/pipeline/new/AGENT-CONNECT.md`, untracked draft).
- `PIPELINE_MCP_WALLETS` isn't set, so the agent doesn't know the wallet names; the installer or the wallet could write it.
- Config for each agent: `agent-config/` (untracked) has Claude Code and Antigravity JSON; Codex needs TOML (`~/.codex/config.toml`), and its support for skills needs checking.

## 6. The window launcher (pipeline D118)

- Linux terminals are untested on a real desktop: each terminal's arguments come from its documentation, and the tests fake the launch.
- `$TERMINAL` is assumed to take `-e`.
- No window without a display (SSH, headless, WSL) or from a Snap or Flatpak agent; the error gives the manual command.
- `docs/FEATURES.md` has no rows for the MCP server, the agent flow or the launcher yet.
- "Allow this agent?" is still a plain `y`. An agent that can type into the wallet's terminal could answer it; the launched window is outside the agent's reach, but a stronger confirmation (a code shown on screen) would not depend on that.

## 7. Git and process

- `MVP_harness_integration_mac` (pushed) holds the rename, the launcher and the MVP merge. `MVP_harness_integration` on GitHub doesn't have the launcher commit yet and is 26 commits behind MVP.
- Commit messages on these branches did not go through the humanizer (the skill wasn't loaded in the session).
- Before a PR into MVP: run every offline tier, write the PR's Tests section, and do the testnet transaction the `create-pr` skill asks for.
- Pipeline tests that fail on this Mac on plain MVP as well: four in `test_zkapi_routing.py` and `test_refused_socks_connection_never_resolves_the_remote_provider_locally`.
- Not committed: the stashed `setup-engine-user.sh` change (`uv sync` instead of `uv export`).
