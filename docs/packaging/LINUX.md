# Shipping on Linux: findings and suggestions

Findings from a long design discussion about turning the wallet into something a user installs on their own Linux machine. This file is for an agent, or a person, picking up the packaging work. It records:
- what was decided and why;
- what was checked and found;
- approaches that look workable.

**Everything under "Suggestions" is a suggestion, not an agreed plan.** Decisions the owner did make are marked as decisions.

The code moves fast. File and line references are a starting point, so re-check them before relying on them. **Read [HANDOFF.md](HANDOFF.md) first**: it says which branches hold the current code, what to verify before building on this file, and which decisions are still open. The macOS side of the same discussion is in [MACOS.md](MACOS.md).

- **Discussion:** around 2026-11-21. **Written up:** 2026-12-01, on branch `MVP_package`. **Re-checked against the code:** 2026-12-01, against `MVP_web` (`1bdd70a0`) and `origin/MVP` (`88fb36c8`).
- **Where the current code is:** on two branches, and packaging has to cover both.
  - `MVP_web` (`1bdd70a0`, pushed): the web/paste injection model. `MVP_package` was branched at this commit and holds nothing else but these docs.
  - `origin/MVP` (`88fb36c8`): everything else, including zkAPI (§3.8), the zkAPI extension tab and UI tweaks, which `MVP_web` doesn't have.
  - `MVP_web` was waiting to be merged into `MVP`. Until it is, neither branch alone has all the code.
  - The owner's local `MVP` branch was stale (`1933a46f`); compare with `origin/MVP`, not a local `MVP`.
  - `MVP-with-extension` is already merged into `MVP` (PR #79).
- **Line references** are to `MVP_web` (`1bdd70a0`) unless marked "on `MVP`".
- **Decision numbers** were renumbered on `MVP` (policy-engine D160), so a `D<n>` can name different entries on the two branches. Numbers quoted here for zkAPI are from `origin/MVP`.
- **§3.8 and §5.4 (zkAPI) were added at the re-check.** zkAPI landed after the discussion; the owner took no packaging decision about it. Those sections state facts and list open questions only.
- **Scope:**
  - the policy engine daemon;
  - the two front ends: the `wallet` TUI, and `wallet-host` for the browser extension;
  - the Python pipeline;
  - the extension;
  - how all of these could be packaged for Linux.

  The Ownrail website (`frontend/ownrail/`) is only the marketing site and is out of scope.
- **Not humanized** (it lives under `docs/`).

---

## 1. Decisions taken in the discussion

| # | Decision | Reason given |
|---|---|---|
| 1 | **Linux only, for now.** No Windows (native or WSL). macOS is explored separately ([MACOS.md](MACOS.md)) | The security model is built on Linux: separate daemon user, setgid front ends, `SO_PEERCRED`, Landlock, systemd hardening. Adding other platforms later should stay possible, so Linux-specific code is best kept in identifiable places |
| 2 | **WSL is not a target** (see §2) | Windows-side programs can become root in the distro without a password, which defeats the daemon's user separation |
| 3 | **All code runs on the user's machine.** The project runs no backend that sees user data | Owner's requirement |
| 4 | **P-LLM remote by default (OpenRouter), Q-LLM local by default (Ollama).** Both can be switched | Untrusted documents and web pages stay on the machine; only the typed request and the plan leave it |
| 5 | **A root install (`sudo`) once is acceptable.** No root in daily use | Creating the `policy-engine` user and `pe-clients` group, the systemd unit, setgid binaries and a root-owned pipeline needs root. Without them the daemon would run as the user and lose its isolation |
| 6 | **User installs are always setgid mode**, never dev mode | Dev mode (`setup-engine-user.sh --mode dev`) lets the login user reach the socket directly; it exists for development |
| 7 | **One runtime, two front ends.** The TUI and the extension share the daemon, the pipeline launcher and the protocols | Already true: `wallet-host` compiles `wallet/src/helper.rs`, `models.rs` and `trace.rs` through `#[path]`; on `MVP` also `server_manager.rs`, `zkapi_admin.rs` and `zkapi_proxy.rs` (zkAPI, §3.8) |
| 8 | **No silent auto-update.** The user starts every update (`apt upgrade`); the extension updates through Chrome | An updater that can replace a signing daemon is the most dangerous code path |
| 9 | **Version `0.1.0`** for the first build | Owner's choice |
| 10 | **Indexer: no token.** The daemon calls `https://rpc.tanishq.fyi/apps/indexer/` directly, with no Cloudflare Access token in between | Owner's decision. A shared token can't ship in a public package anyway. **The code doesn't match yet** (see §5.3) |
| 11 | **Nothing is published yet.** No APT repo, no GitHub Pages, no Chrome Web Store for now. The goal is to prove that a package builds and installs, and that it connects to the extension on another machine | Owner doesn't want the product visible yet. The indexer wasn't ready |
| 12 | **Only rirzoo, ShashGreninja and Klaidoscope14 make releases**, the same people who merge | Same trust boundary as merges |
| 13 | **The extension merge, the indexer work and interpreter changes belong to other people.** Packaging should absorb their changes, not make them | Owner's instruction |

---

## 2. Why not WSL

WSL2 works technically: systemd runs, Landlock is available (ABI 7 on the tested kernel), and the extension's `install.sh` and `install.ps1` can already register a host that Windows Chrome starts through `wsl.exe`. It was dropped for security reasons that can't be fixed in code.

### 2.1 Windows controls the distro

- **Root without a password:** any program running as the Windows user can run `wsl.exe -u root -e <cmd>`. That gives root inside the distro with no password and no prompt. `sudo` and the `policy-engine` user mean nothing against it.
- **The whole disk:** the distro's disk is a VHDX file in the Windows user's profile. Windows programs can copy it (`wsl --export`, or the file itself) and read it offline.
- **The file system:** `\\wsl$\<distro>\` exposes the files to Windows programs.
- **The hypervisor:** the Linux kernel runs in a lightweight VM that Windows owns.

### 2.2 What that means for this wallet

| Asset | On native Linux | On WSL |
|---|---|---|
| Keystores (`/var/lib/policy-engine`) | Readable only by `policy-engine` and root | Readable by **any Windows program** the user runs (root through `wsl.exe -u root`, or the VHDX) |
| Policy password, keystore password | Typed into a terminal or approval window, kept in the daemon | The Windows side can log keystrokes (the terminal and Chrome are Windows apps), or attach to the daemon as root |
| `store.json`, `history.db` | Daemon-only | Readable as above |
| Native host manifest | In the user's `~/.config` or `/etc` | In the **Windows registry** (`HKCU`), writable by any Windows program, so it can point Chrome at a fake host |

On native Linux, a user-level program has to escalate to root first, and the design makes that the hard part. On WSL, every user-level Windows program **starts** with root inside the distro.

The keystore files are still encrypted (scrypt in Foundry keystores), so stealing them alone isn't enough: an attacker also needs the password, from a keylogger or by brute force against a weak password. That's a lower bar than on Linux, though, where they'd first have to break out of the user account.

### 2.3 What is the same on native Linux

Some attacks work on Linux too, and the discussion concluded they are **out of scope for software**:
- a keylogger running as the user (X11 lets any client read keystrokes);
- a fake `sudo` alias in `~/.bashrc` that captures the password during install;
- a fake `wallet` earlier on `PATH`;
- a fake native host manifest in `~/.config/google-chrome/NativeMessagingHosts/`.

These are user-level compromises that no wallet software can fully defend against. The real fixes are outside this project:
- hardware wallets;
- on-chain limits (a Safe, or ERC-4337 spending policies);
- Wayland instead of X11.

The design already limits damage: caps, the approval card, the policy-password override, and LLM text kept off the approval screen. Some of these could be made harder, as suggestions:
- `ownrail doctor` could warn when a user-level manifest exists next to the system one;
- it could warn when `wallet` on `PATH` isn't `/usr/bin/wallet`.

### 2.4 If WSL comes back later

Shipping the Linux packages and telling WSL users "this is less safe" would be honest. It could be revisited if Windows support is wanted; the code mostly works there today. It isn't a target now.

---

## 3. What was checked, and the results

### 3.1 Python 3.14

`pyproject.toml` says `requires-python = ">=3.14"` and `.python-version` is `3.14`. Nothing in the code needs 3.14 (measured during the discussion, before `MVP_web` and zkAPI; not re-run since):
- On 3.12: 515 tests passed and 29 failed.
- The same 29 fail on 3.14, because they need a running engine.

So 3.14 is a choice, not a requirement. For packaging it matters little: the suggested bundle ships its own Python (python-build-standalone through `uv`), so the distro's Python version is irrelevant.

### 3.2 PyTorch

CPU PyTorch is the default since PR #77:
- extras `cpu` / `cuda`;
- `setup-engine-user.sh` uses `TORCH_EXTRA`;
- the pytorch-cpu index.

That keeps the pipeline bundle around 1 GB lighter than a CUDA build. A package build would use `--extra cpu`.

### 3.3 Models

| Model | Where it comes from | Size and notes |
|---|---|---|
| Document injection classifier | `pipeline.injection.download` → `/opt/ef-pipeline/models` | About 620 MB |
| Web and paste injection classifier (`MVP_web`, pipeline D94–D96) | `pipeline.injection.web_download` → `/opt/ef-pipeline/web_models` | Pinned revision, each file checked against its SHA-256; public repo, no login |
| Chromium for web pages | `playwright install chromium` → `/opt/ef-pipeline/browsers` | Needs Chromium's system libraries |
| Q-LLM (local) | Ollama, outside the package | Ollama is a separate install; `qwen2.5:7b-instruct` was the model used in testing |
| P-LLM (remote) | OpenRouter, user's key | Key in the user's config, never in the package |

The child runs with `HF_HUB_OFFLINE=1`, so every model must already be on disk.

### 3.4 How the current developer install works

`policy-engine/scripts/setup-engine-user.sh [--mode dev|setgid] [cast]` is the developer route. Its steps are the ones a package would have to repeat:

1. It creates the `policy-engine` user and `pe-clients` group, plus `/var/lib/policy-engine` (mode 0700).
2. It installs `cast` and `policy-engine` to `/usr/local/bin`, and the unit to `/etc/systemd/system/policy-engine.service`.
3. It creates `/etc/policy-engine/env` (mode 0600, root) if missing.
4. It sets the policy password through `policy-engine password set`, run as the engine user.
5. **Setgid mode** installs `wallet` as `root:pe-clients`, mode 2750, with `setfacl -m u:<user>:rx`.
6. `install_pipeline()` builds `/opt/ef-pipeline`:
   - `app/`: a root-owned copy of only `pipeline/`, `schemas/`, `pipeline-outputs/`, `pyproject.toml` and `README.md`. It deletes `app/pipeline/injection/models` (the dev-mode model folder) and every `__pycache__`. `training/` (the web classifier's training code, on `MVP_web`) and the rest of the checkout are not copied;
   - `venv/`: from `uv export --frozen --no-dev … --extra <torch>`, then the app installed editable;
   - `python/`: a uv-managed interpreter;
   - `browsers/`, `models/` and `web_models/` (the last on `MVP_web` only).

The script is interactive. It asks for CPU or CUDA PyTorch (`TORCH_EXTRA`), and on `MVP` it also asks whether to install optional zkAPI support (default No; §3.8). A package can't ask during `apt install`, so where each answer is made is an open question (§9).

It doesn't install `wallet-host`. `extension/README.md` describes that as a manual `install` plus `setfacl`, then `extension/native-host/install.sh --mode setgid`, which writes a **per-user** manifest in `~/.config/google-chrome/NativeMessagingHosts/`.

### 3.5 What the front ends rely on at run time

The packaging has to keep these:

| Fact | Where |
|---|---|
| Socket path `/run/policy-engine/engine.sock` | `proto/src/lib.rs:17`, `bridge/src/bin/wallet-host.rs:18` (the `WALLET_SOCKET` override is for demos) |
| Pipeline root `/opt/ef-pipeline` (`INSTALL`) | `wallet/src/helper.rs:26` |
| Setgid mode: `getegid() != getgid()`. It requires Landlock and runs `check_owned` | `wallet/src/helper.rs` |
| `check_owned`: every path from `/opt/ef-pipeline` up to `/` must be root-owned and not group- or other-writable, or the pipeline won't start | `wallet/src/helper.rs` |
| The child is `venv/bin/python -I -m pipeline.serve` with a cleared environment. The interpreter grandchild is `python -I -m pipeline.interpreter`, run in `app/` | `helper.rs`, `pipeline/interpreter/job.py` |
| `app/` must keep `pipeline/`, `schemas/` and `pipeline-outputs/` side by side | `pipeline/core/paths.py`, the interpreter's working directory |
| Landlock read + execute: `/usr`, `/lib`, `/lib64`, `/etc` and the target of `/etc/resolv.conf`, `/proc`, `/sys/devices/system/cpu`, `/dev/urandom`, the install, a uv-managed interpreter's prefix, the browsers and the model folders. Read + write: the session dir, `/dev/shm`, `/dev/null`. TCP connect: 443 and the configured local / loopback ports. On `MVP` also a Unix-socket connect to the zkAPI proxy socket inside the session dir. `docs/PIPELINE-STDIO.md` §6 is the authoritative list | `helper.rs:156–184` (`:149–172` on `MVP`) |
| The daemon finds `cast` through `PATH` | `engine/src/cast.rs` |
| The daemon reads its settings from `/etc/policy-engine/env` (`EnvironmentFile=-`) | `scripts/policy-engine.service` |
| The front ends drop the setgid group after connecting (`setresgid`) | `wallet/src/main.rs:192` (`:199` on `MVP`), `wallet-host.rs:111` (`:126` on `MVP`) |

### 3.6 The extension, after the merge

- `extension/` is MV3. Its permissions are `sidePanel`, `nativeMessaging` and `storage`. The host name is `com.ef.wallet`.
- The `key` in `manifest.json` pins the ID to `efbnkdiacejkfegcmcagkbiaeofljflh`. `native-host/check-id.sh` checks that install files agree with it.
- `background.js` calls `chrome.runtime.connectNative("com.ef.wallet")`. Chrome starts `wallet-host`, and the two talk over stdio with 4-byte length prefixes.
- `wallet-host` runs the real pipeline under Landlock (Extension D162; `docs/policy-engine/EXTENSION-CAMEL.md`).
  - Its model settings: `~/.config/wallet-extension/models.json`, or an `ollama_model` file. With neither, local Ollama.
  - Its log: `~/.local/state/ef-wallet/wallet-host.log`.
- `policy-engine/bridge/` is a **separate Cargo workspace** with its own `Cargo.lock`. The main workspace has `engine`, `proto` and `wallet` only, so `cargo test --workspace` skips it.
- The old WebSocket bridge (`bridge/src/main.rs`, port 8787) and `native-host/mock_pipeline.py` are **gone** from `MVP`. Earlier concerns about shipping them no longer apply.
- `bridge/src/zk.rs` is new on `MVP`: the extension's zkAPI tab (policy-engine D164–D177 on `MVP`). See §3.8.
- On `MVP`, browser-side setup (onboarding progress, default wallet, appearance) is kept in extension storage, and model keys stay in the host's private config (Extension D163). Nothing for a package to install; removing the packages does not reset the extension.
- `install.sh` still has a WSL branch that hands over to `install.ps1`. It's harmless on Linux.

### 3.7 CI that exists

`.github/workflows/tests.yml` runs on PRs and pushes to `MVP` only:
- **Python job:** uv, `--extra cpu --extra webdata`, Playwright Chromium, tesseract, the model downloads, the `policy-engine` debug build, `pytest`, the test-index check.
- **Rust job:** fmt, clippy, tests.

It builds nothing that is shipped, and it doesn't install anything system-wide. (The workflow differs slightly between the branches: the `--extra webdata` sync and the training tests come from `MVP_web`.)

### 3.8 zkAPI (on `MVP` only; landed after the discussion)

zkAPI lets the wallet pay for P-LLM and Q-LLM inference from a private on-chain note instead of a provider key. It arrived on `MVP` after the packaging discussion (PRs #95, #97, #99, #100). **The owner took no packaging decision about it.** This section only states what the code on `origin/MVP` does; §5.4 lists what is open. Sources on `MVP`: policy-engine D156–D159 and D164–D177, ARCHITECTURE ("zkAPI setup and process ownership", "zkAPI in the extension"), `docs/PIPELINE-STDIO.md` §5 (`inference`), `docs/ENGINE-SOCKET.md` (`authorize`), INADEQUACIES 86.

| Fact | Where (on `MVP`) |
|---|---|
| Two extra programs: `zkapi-clientd` (Go) and `zkapi-walletd` (Rust, built as the `zkapi` binary), plus a proof setup (`request.pk`, `request.vk`, `withdrawal.pk`, `withdrawal.vk`, `manifest.json`) | `policy-engine/scripts/install-zkapi-clientd.sh` |
| They are built from the repo's orphan branch `zkapi-source` at a pinned commit (`ZKAPI_SOURCE_COMMIT`), version `0.1.6`. The script installs Go `1.25.14` (SHA-256 pinned) or Rust (rustup) if missing, and checks the proof files against pinned hashes | same script |
| The script refuses to run on anything but Linux x86_64, and refuses to run as root; `setup-engine-user.sh` calls it with `sudo -u <login user>` when the user answers yes | same script, `setup-engine-user.sh` |
| It installs per user: `~/.local/bin/zkapi-clientd`, `~/.local/bin/zkapi-walletd`, `~/.local/share/zkapi-clientd/proof-setup/`. The client's config, keys and state live in `~/.config/zkapi-clientd` | same script |
| The wallet finds `zkapi-clientd` through `ZKAPI_CLIENTD_BIN`, then `PATH`, then `~/.local/bin`. For its availability display it looks for `zkapi-walletd` on `PATH` then `~/.local/bin`, and for the proof setup at `<directory of zkapi-walletd>/../share/zkapi-clientd/proof-setup` | `wallet/src/server_manager.rs` (`find_binary`, `component_status_in`, `proof_assets_present`) |
| The wallet starts and reaps only the Go client; the client starts `zkapi-walletd` itself. How the client locates `zkapi-walletd` and the proof setup was not checked (it is in the `zkapi-source` branch, not in this tree) | `server_manager.rs` line 3 |
| The client runs as the login user, started by `wallet` or `wallet-host`; there is no systemd unit for it. The pipeline child reaches it only through a proxy socket the front end binds in the session dir (Landlock rule in §3.5) | `server_manager.rs`, `zkapi_proxy.rs`, D157 |
| First funding and recovery open upstream's CLI in a desktop terminal; the code tries, in order, `ptyxis`, `gnome-terminal`, `konsole`, `xfce4-terminal`, `x-terminal-emulator` on `PATH` | `server_manager.rs`, `find_terminal_emulator` |
| Each zkAPI money move is approved with the policy password through the `authorize` socket message | D158, `docs/ENGINE-SOCKET.md` |
| zkAPI may use Ethereum mainnet, by the owner's decision of 2026-11-30, as an exception to testnets-only. The engine's own networks stay pinned to testnets | D158 |
| `SETUP.md` on `MVP` says the setup "builds only `zkapi-clientd` from commit `32b97d19…`". The script it calls builds both programs from `zkapi-source`. The script is what runs; the `SETUP.md` paragraph is out of date | `SETUP.md` |

Not checked at the re-check: whether `zkapi-clientd`/`zkapi-walletd` build for arm64 Linux or macOS, how large the proof setup is, and and whether installing the programs system-wide (e.g. `/usr/bin` with `/usr/share/zkapi-clientd/proof-setup`) would work. The wallet's lookup above would find them there, but the Go client's own lookup is unknown and nobody has tried it.

---

## 4. Suggestions: how the packaging could look

### 4.1 Principles that seemed to fit

These came out of wanting packaging to keep working while other people change the extension, the indexer and the interpreter:

| Principle | Meaning | Why it might help |
|---|---|---|
| **New folders only** | Packaging lives in `packaging/` and `.github/workflows/`, leaving `engine/src`, `wallet/src`, `bridge/`, `extension/` and `pipeline/` alone | Fewer merge conflicts with work in progress; the shared files (`types.rs`, `lib.rs`, `main.rs`) stay untouched |
| **Derive, don't copy** | Generate the packaged systemd unit from `scripts/policy-engine.service`, rewriting only paths. Copy whole directories into the pipeline bundle, not file lists | A new hardening line or a new interpreter module is picked up without a packaging change |
| **Build what exists** | Build `wallet-host` and the extension zip when `policy-engine/bridge` and `extension/` exist (they do now on `MVP`) | Packaging copes with branches that lack them |
| **Configuration, not code** | Network, RPC, indexer URL and anything else the daemon reads go in `/etc/policy-engine/env`, from a commented template | A new setting is a template line, not a rebuild |
| **Lean on existing interfaces** | `cargo build --locked`, `uv.lock`, `/opt/ef-pipeline`, `engine.sock`, `policy-engine password set` | If those stay put, internal changes don't touch packaging |
| **Test the installed product** | CI installs the `.deb` files on a clean runner and runs a payment on anvil through the installed binaries, under the real sandbox | A new file, port or path the code starts needing shows up before users hit it |

### 4.2 Packages

The tool suggested is `nfpm`. It builds `.deb` (and later `.rpm`) from YAML, with no Debian packaging knowledge needed.

| Package | Contents |
|---|---|
| `ownrail-engine` | `policy-engine`, `wallet` (setgid), `wallet-host` (setgid), a pinned `cast`, the systemd unit, the native host manifests |
| `ownrail-pipeline` | `/opt/ef-pipeline`: Python, venv, `app/`, Chromium. The models could be included or downloaded by `ownrail setup`; that's a size trade-off |
| `ownrail` | Meta-package depending on both, plus system packages: `curl` (indexer), `tesseract-ocr`, `acl`, Chromium's libraries |

Splitting the packages means an interpreter-only change rebuilds and ships only `ownrail-pipeline`.

This table predates zkAPI and has nothing for it; whether and how zkAPI is packaged is open (§5.4).

### 4.3 A possible install layout

```
/usr/lib/ownrail/policy-engine             daemon binary
/usr/lib/ownrail/wallet-host               root:pe-clients 2750 (setgid), ACL for the installing user
/usr/lib/ownrail/bin/cast                  pinned Foundry cast (the unit's PATH points here)
/usr/lib/ownrail/VERSION                   product version, so doctor can report it without a --version flag
/usr/bin/wallet                            root:pe-clients 2750 (setgid), ACL
/usr/sbin/ownrail                          setup | doctor | add-user | models | uninstall
/lib/systemd/system/policy-engine.service  rendered from scripts/policy-engine.service
/etc/policy-engine/env                     0600 root, from a commented template (kept on upgrade)
/opt/ef-pipeline/{python,venv,app,browsers,models,web_models}   root-owned (check_owned)
/etc/opt/chrome/native-messaging-hosts/com.ef.wallet.json
/etc/chromium/native-messaging-hosts/com.ef.wallet.json
/var/lib/policy-engine/                    the daemon's state (keystores, store.json, history.db)
```

Notes:
- `/opt/ef-pipeline` and the socket path are compiled into the binaries, so the package keeps them. Moving them would be a code change for the owners.
- **System-wide native host manifests** (under `/etc/...`, root-owned) are harder for a user-level program to tamper with than the per-user ones `install.sh` writes. Chrome still lets a per-user manifest win, though, so `doctor` checking for one is worthwhile. Brave and Edge read their own directories; snap Chromium can't use native messaging from `/etc`.
- The binaries are built on **ubuntu-22.04** in CI, so they run on any newer glibc.

### 4.4 Install-time scripts (`postinst`, `prerm`, `postrm`)

These repeat the root steps of `setup-engine-user.sh --mode setgid`:
1. Create the user and group.
2. Set file modes, and `chown -R root:root /opt/ef-pipeline`.
3. Run `systemctl daemon-reload`, enable the service and restart it on upgrade.
4. Back up `store.json` and `history.db` before a new engine runs its migrations.

The interactive parts (policy password, network, RPC, models, Ollama, OpenRouter key, adding the user to the ACL) fit better in **`ownrail setup`**, because `apt` scripts shouldn't prompt.

On `purge`, `postrm` should ask before deleting keystores, or refuse to.

### 4.5 `ownrail doctor`

Checks that came up:
- the service is running and the socket exists, with the right group;
- the binaries are setgid with the ACL;
- Landlock is available;
- `/opt/ef-pipeline` passes the ownership check;
- the models and Chromium are present;
- Ollama is reachable and the model is pulled;
- the OpenRouter key exists, if remote is chosen;
- the system native host manifests exist with the right extension IDs;
- a stray per-user manifest or a snap browser;
- `wallet` on `PATH` resolves to `/usr/bin/wallet`;
- the indexer answers;
- versions are consistent.

### 4.6 Scripts in the repo

```
VERSION                          0.1.0
CHANGELOG.md                     per release; marks releases with DB migrations
rust-toolchain.toml              pins the compiler for repeatable builds
packaging/README.md
packaging/build.sh               one entry point → dist/
packaging/lib/build-rust.sh      cargo build --release --locked (main workspace) and
                                 --manifest-path policy-engine/bridge/Cargo.toml --bin wallet-host --locked
packaging/lib/build-pipeline.sh  the /opt/ef-pipeline bundle, built in CI from uv.lock --extra cpu
packaging/lib/build-extension.sh zips extension/ without tests/, design/, RED-TEAM.md, install.ps1
packaging/lib/fetch-cast.sh      pinned Foundry release, checksum verified
packaging/systemd/render-unit.sh rewrites ExecStart and adds PATH=/usr/lib/ownrail/bin:/usr/bin
packaging/nfpm/*.yaml
packaging/debian/{postinst,prerm,postrm}
packaging/config/env.template
packaging/config/native-host.json.in   allowed extension IDs filled in at build time
packaging/bin/ownrail
packaging/test/smoke.sh          install the .debs on a clean machine, setup non-interactively, anvil payment
packaging/install.sh             for later, when there is an APT repo
.github/workflows/package.yml    build and smoke test; uploads the .debs as a workflow artifact
docs/packaging/                  this file, MACOS.md, and whatever the packaging work adds
```

The files that might change outside `packaging/`:
- `.gitignore` (`dist/`);
- a short install pointer in `README.md`, humanized like any README prose;
- a line in `SETUP.md`.

`setup-engine-user.sh` could stay as the developer route.

### 4.7 The pipeline bundle

Building `/opt/ef-pipeline` **in CI**, not on the user's machine, means:
- users don't need PyPI, `uv` or network access at install time;
- everyone gets exactly the tested dependency set;
- the install is fast.

`build-pipeline.sh` would:
1. take `install_pipeline()` from `setup-engine-user.sh`;
2. point it at a staging directory;
3. keep the same `app/` layout and the root ownership the package sets.

A `uv`-managed Python is a python-build-standalone build, which is relocatable as long as it ends up at the same absolute path. `/opt/ef-pipeline` is fixed, so that holds. Installing the app non-editable could be considered, but `pipeline/core/paths.py` reads `schemas/` relative to the code, so the editable install with the `app/` copy is the known-good route.

---

## 5. How the other work fits in

### 5.1 Extension

Merged into `MVP`. Packaging would:
- build `wallet-host` from the bridge workspace;
- write the system manifests;
- produce the extension folder or zip.

The smoke test could start `wallet-host` the way Chrome does (stdio, length-prefixed), send `hello` and expect a reply.

### 5.2 Interpreter and pipeline changes

All plain Python under `pipeline/`, so they flow in through the whole-directory copy:
- New dependencies arrive through `uv.lock`.
- If new data the pipeline needs stays under `pipeline/` or `schemas/`, nothing in packaging changes.
- A new network port or file path is a Landlock change in `wallet/src/helper.rs`, for the wallet owner. The smoke test running the real sandbox would catch it.
- A new model works like `web_models`: a download step in the bundle, a folder under `/opt/ef-pipeline`, and a launcher change (as `1bdd70a0` did).

### 5.3 Indexer

- **The code on `MVP`:**
  - `engine/src/daemon/indexer.rs` (`POLICY_INDEXER_URL`, default `https://rpc.tanishq.fyi/apps/indexer/`) calls `curl`.
  - `daemon/graphql.rs` (`POLICY_INDEXER_GRAPHQL_URL`) uses the same `Http::from_env`.
- **The mismatch with decision #10:** `Http::from_env` still requires `CF_ID`/`CF_SECRET` (or `CF_CLIENT_*`) unless the URL is loopback, and fails with "the indexer needs a Cloudflare Access token". The token would have to become optional (sent only when set) before a package without a token can use the indexer. That's a change for the indexer's owner.
- **What packaging adds:**
  - a `curl` dependency;
  - the indexer variables, commented, in `env.template`;
  - a `doctor` reachability check.
- **Privacy:** the indexer is a server the project runs, so it sees which addresses users look up. That's worth stating in user-facing docs, and the URL override lets a user point at their own.

### 5.4 zkAPI

The facts are in §3.8. Nothing about packaging zkAPI has been decided. What a package would have to settle, and what the agent should put to its developer (who may need the owner or the zkAPI branch's owner):

- **Ship it at all in the first package?** It is opt-in in the dev setup (default No). Leaving it out keeps the first package smaller; the wallet already shows zkAPI as unavailable when the programs are missing.
- **Where the programs live.** The dev script installs them per user in `~/.local`. A package would put them somewhere root-owned. The wallet's lookup (§3.8) allows `PATH`; the Go client's own lookup of `zkapi-walletd` and the proof setup has to be read in `zkapi-source` first.
- **Where they are built.** Today on the user's machine (needs Go, Rust, cmake, a C compiler and GitHub access to the repo). A package would build them in CI from the same pins.
- **Which architectures.** The script supports Linux x86_64 only.
- **The terminal dependency.** First funding and recovery need a desktop terminal from the list in §3.8; a headless machine can't do them.
- **Security model.** The client's keys and state are in the user's home, readable by anything running as the user; they are not behind the `policy-engine` user like the engine's keystores. This is how the code works today, not a packaging choice, but user-facing docs should not imply otherwise.
- **Mainnet.** D158 allows zkAPI on mainnet; the engine stays on testnets. Packaging defaults must not widen this, and the safety rules in `AGENTS.md` still apply to everything else.

---

## 6. Testing without publishing (the current goal)

The owner wants to check that packages build and install on another machine, and connect to the extension, **without the product being visible anywhere**.

### 6.1 Getting the `.deb` files to a test machine

| Route | Who can see it |
|---|---|
| Build locally with `packaging/build.sh`, then `scp dist/*.deb` to the test box | Only you |
| CI uploads the `.deb` files as a **workflow artifact** (kept 90 days) | People with access to the repo |
| A **draft** GitHub Release | People with access to the repo |

`sudo apt install ./ownrail_0.1.0_amd64.deb ./ownrail-*.deb` runs exactly the same install scripts an APT repo would. So this tests the real install.

### 6.2 Connecting the extension with no Web Store

1. Install the packages, then run `sudo ownrail setup`.
2. Copy `dist/ownrail-extension/` to the test machine.
3. In `chrome://extensions`, turn on Developer mode, click **Load unpacked** and select the folder.
4. Because of the manifest's `key`, the ID is `efbnkdiacejkfegcmcagkbiaeofljflh` on every machine. That matches the `allowed_origins` in the system manifest, so the panel connects.

Chrome on Linux doesn't install a self-hosted `.crx` by double-click, so "Load unpacked" is the practical way to test.

### 6.3 Test builds and versions

Test builds can come from any branch without tags. A version like `0.1.0~dev+<short-sha>` sorts below a later `0.1.0`, so a real release will upgrade them cleanly.

---

## 7. Later: publishing and republishing

### 7.1 Release flow

1. Merge the work. **Stable releases come from `main`** (after `MVP` → `main` through a reviewed PR); beta builds could come from `MVP`.
2. Bump `VERSION`, write the changelog entry, and tag `v0.x.y`.
3. CI on the tag runs every test, builds everything, installs it on a clean runner and runs the anvil smoke test. **If anything fails, nothing is published.**
4. CI then publishes:
   - the `.deb` files to an APT repo, with a re-signed index;
   - a GitHub Release with checksums, artifact attestations and SBOMs;
   - the extension zip, for the Chrome Web Store.
5. Users get the packages on their next `sudo apt upgrade`. Chrome updates the extension after Google's review, which takes hours to days.

### 7.2 APT on GitHub Pages, if chosen later

1. Create a GPG key used only for the repo; its secret goes in the Actions secrets.
2. Build the index with `apt-ftparchive` (`Packages`, `Release`, signed `InRelease`).
3. Push it to `gh-pages`.
4. `install.sh` downloads the public key to `/etc/apt/keyrings/ownrail.gpg`, adds `deb [signed-by=…] https://<owner>.github.io/<repo> stable main`, then runs `apt install ownrail`.

**Caveat:** Pages sites are public even for private repos, unless the plan restricts visibility, and `apt` can't log in to a restricted site. That's why it was deferred (decision #11).

### 7.3 Which update channel each change uses

| Change | Rebuilt | Reaches users through |
|---|---|---|
| Interpreter, pipeline, prompts, readers | `ownrail-pipeline` | `apt upgrade` |
| Engine, indexer client, TUI, `wallet-host` | `ownrail-engine` | `apt upgrade` |
| Extension UI | extension zip | Chrome Web Store review, then auto-update (days) |
| Model revision | nothing; the pinned revision changes | `ownrail setup --models`, which `doctor` prompts for |
| `history.db` schema | `ownrail-engine` | migration on start, after postinst's backup |

A consequence worth considering: keep the extension **thin**, so most fixes go through apt with no store review.

### 7.4 Keeping old and new versions working together

For a while after a release, users can have a new extension with old packages, or the other way round.
- The socket protocol is already versioned: `hello.version` is 2 (raised to 2 by D135), and a mismatch gets `bad_version` (`docs/ENGINE-SOCKET.md`).
- Accepting the current and the previous message versions, for one release, between the extension and `wallet-host` would make update order irrelevant.
- For a breaking change, the packages could ship first and the extension later. The panel could show "run `sudo apt upgrade`" on a mismatch, instead of failing.
- Database migrations only go forward, so rollback (`apt install ownrail=<old>`) is safe only across releases without a migration. The changelog marking those helps.

### 7.5 Channels and the extension ID

- **Channels:** two APT suites (`stable` and `beta`) and two Web Store items (an unlisted beta and a public stable). The system manifest's `allowed_origins` can list both IDs.
- **The ID:** the Web Store assigns its own key and ID on first upload. Copying the store's public key into `manifest.json` keeps unpacked dev builds and store builds on the **same** ID; otherwise the manifest has to list two. The store costs a one-time $5 developer fee and reviews every update; `nativeMessaging` tends to make reviews slower.

---

## 8. Small changes that could help, for other owners

None of these blocks a first package.

| Suggestion | Area | Why |
|---|---|---|
| Make the indexer's Cloudflare token optional | indexer | Decision #10; without it, a tokenless install can't reach the indexer (§5.3) |
| Add `bridge` to the main Cargo workspace, and move `helper.rs`, `models.rs` and `trace.rs` into a small shared crate in place of `#[path]` | wallet, extension | One `Cargo.lock`, and `cargo test --workspace` covers the host. A moved file can't silently break the host build. The `landlock` version (`=0.4.7`) wouldn't need to be kept in step by hand |
| A `--version` flag on `policy-engine`, `wallet` and `wallet-host` | engine, wallet | For `doctor` and bug reports. It touches the shared `main.rs`, so the other owners hear first |
| Keep daemon settings in environment variables | indexer, engine | Packaging stays configuration-only |
| Keep pipeline data under `pipeline/` or `schemas/` | pipeline | The bundle copy stays automatic |
| Drop or mark the WSL branch in `extension/native-host/install.sh` and `install.ps1` | extension | Matches decision #2; today they're harmless |
| Fix the zkAPI paragraph in `SETUP.md` on `MVP` (§3.8) | zkAPI | It describes an older install script |

---

## 9. Open questions

None of these is decided. The agent doing the work should not settle them on its own: it should work out what each choice depends on (size, network at install time, supported distros, who maintains what, security impact), and put the question with those parameters to its developer, who decides or takes it to the owner. Record the answer in §1 as a decision, with the date and who made it.

- Is the first package built from `MVP` after `MVP_web` is merged, or before (and then from which branch)? See [HANDOFF.md](HANDOFF.md) §2.
- Where are the two setup-time answers made: PyTorch CPU or CUDA, and zkAPI yes or no (§3.4)? Fixed at build time, a separate package, or `ownrail setup`?
- The zkAPI questions in §5.4.
- Should the models ship inside `ownrail-pipeline` (a large package, works offline) or be downloaded by `ownrail setup` (small package, needs network once)?
- Should Ollama be recommended, checked by `doctor`, or installed by `setup`? It has its own installer and service.
- Which browsers get a system manifest: Chrome, Chromium, Brave, Edge? Snap Chromium can't be supported this way.
- Which distros are tested? Ubuntu 22.04 and 24.04 and Debian 12 are the obvious set; Landlock needs kernel 5.13 or newer, and newer ABIs for some rules.
- Should `ownrail add-user` exist, for machines where more than one login user needs the wallet? The ACL is per user.
- Should `requires-python` be relaxed from 3.14? It doesn't matter for the bundle, but it does for developers.
