# Shipping on macOS: findings and suggestions

Findings from a design discussion about shipping the wallet to macOS alongside Linux. It is written for an agent (or a person) picking up the macOS work: it records what was checked, what was decided, and approaches that look workable. **Everything under "Suggestions" is a suggestion, not a plan anyone has agreed to.** Treat the file and line references as a starting point: the code has moved since, and some of it may move again, so re-check them before relying on them.

**Read [HANDOFF.md](HANDOFF.md) first**: it says which branches hold the current code, what to verify before building on this file, and which decisions are still open. Most of the Linux findings in [LINUX.md](LINUX.md) (the install steps, the runtime facts in its §3.5, the indexer, the release ideas) apply here too and are not repeated.

- **Discussion:** around 2026-11-21. **Written up:** 2026-12-01, on branch `MVP_package` (last commit `1bdd70a0`). **Re-checked against the code:** 2026-12-01, against `MVP_web` (`1bdd70a0`) and `origin/MVP` (`88fb36c8`).
- **Where the current code is:** `MVP_web` holds the web/paste injection model; `origin/MVP` holds everything else, including zkAPI (§7.1). `MVP_web` was waiting to be merged into `MVP`, so neither branch alone had all the code. The checks in §2 were run on `MVP_web` (`1bdd70a0`).
- **Line references** are to `MVP_web` (`1bdd70a0`) unless marked "on `MVP`".
- **§7.1 (zkAPI) was added at the re-check.** zkAPI landed after the discussion; nothing about it on macOS was discussed or decided.
- **Scope:** the policy engine daemon, the two front ends (`wallet` TUI, `wallet-host` for the extension), the Python pipeline and how they could be packaged for macOS. The Ownrail website (`frontend/ownrail/`) is not part of the runtime and is out of scope.
- **Not humanized** (it lives under `docs/`).

---

## 1. Decisions already taken in the discussion

These came out of the conversation with the project owner. They frame everything below.

| # | Decision | Reason given |
|---|---|---|
| 1 | **Linux is the first and main target.** Ship Linux before macOS | The security model (separate daemon user, setgid front ends, `SO_PEERCRED`, Landlock, systemd hardening) is built on Linux |
| 2 | **WSL2 is not a target.** No Windows support for now, native or through WSL | On WSL any Windows program can run `wsl.exe -u root` with no password, so the daemon's user separation gives no protection against Windows-side malware |
| 3 | **macOS is being explored** as the second platform | Owner's request; this file is the result |
| 4 | All code runs on the user's machine; no backend of the project's own sees user data | Owner's requirement |
| 5 | **P-LLM remote by default (OpenRouter), Q-LLM local by default (Ollama)** | Untrusted documents and web pages stay on the machine; only the typed request and the plan leave it |
| 6 | **Admin rights once, at install** (`sudo` / the installer's admin prompt). None in daily use | Creating the daemon's user and group, the boot service, setgid binaries and a root-owned pipeline needs root. Without them the daemon would run as the user and lose its isolation |
| 7 | **One runtime, two front ends.** The `wallet` TUI and `wallet-host` (extension) share the daemon, the pipeline launcher and the protocol | Already true in the code now: `wallet-host` compiles `wallet/src/helper.rs`, `models.rs` and `trace.rs` through `#[path]`; on `MVP` also `server_manager.rs`, `zkapi_admin.rs` and `zkapi_proxy.rs` |
| 8 | **No silent auto-update** of the daemon; the user starts every update | An updater that can replace a signing daemon is the most dangerous code path |
| 9 | Testnets only (sepolia, ephemery, hoodi, anvil) | `AGENTS.md` safety rules; the installer's defaults keep this pin |

---

## 2. What was checked, and the results

### 2.1 Rust: type check for `aarch64-apple-darwin`

`cargo check --target aarch64-apple-darwin` was run on Linux. The bundled SQLite (`libsqlite3-sys`) needs Apple's SDK headers to compile its C code, so a stub C compiler and archiver were used (they only create empty output files). That checks Rust types and `cfg`s, not linking. See §11 to reproduce it.

| Crate | Result | Where |
|---|---|---|
| `engine-proto` | Compiles | — |
| `policy-engine` (engine) | **5 errors in 2 functions** | `engine/src/daemon/conn.rs:239–250` (`libc::ucred`, `SO_PEERCRED` in `peer_user`), `engine/src/daemon/mod.rs:167` (`prctl(PR_SET_DUMPABLE)`) |
| `landlock` crate | Does not build on macOS (Linux-only syscalls) | `wallet/Cargo.toml`, `bridge/Cargo.toml` |
| `wallet` (with `landlock` made Linux-only) | **7 errors in 2 files** | `wallet/src/helper.rs` (Landlock use at 17 and ~309, `SYS_landlock_create_ruleset` at ~259 (`:246` on `MVP`), `prctl(PR_SET_NO_NEW_PRIVS)` at ~684 (`:671` on `MVP`)), `wallet/src/main.rs:192` (`:199` on `MVP`) (`setresgid`) |
| `wallet-host` (`bridge/`, own workspace) | Not type-checked; by reading: `setresgid` at `bridge/src/bin/wallet-host.rs:111` (`:126` on `MVP`), socket path at `:18`, and it inherits everything in `helper.rs` | — |

The check was run on `MVP_web` only. The zkAPI modules on `MVP` (`wallet/src/server_manager.rs`, `zkapi*.rs`, `zkpanel.rs`, `zkexpiry.rs`, `bridge/src/zk.rs`) were **not** type-checked for macOS; re-run §11 on the merged code.

Everything else compiled for macOS: Unix sockets, file permission bits (`std::os::unix::fs`), `O_NOFOLLOW`, `umask`, `setrlimit`, `getpwuid_r`, SQLite (types), the crypto crates, ratatui.

**Already portable, and a useful precedent:** `wallet/src/agent.rs` (the `--agent` socket) has a `#[cfg(target_os = "linux")]` `peer_cred` using `ucred` and a `#[cfg(not(target_os = "linux"))]` one using `libc::getpeereid`. Its `peer_process` reads `/proc` and degrades to "unknown" elsewhere. The engine's `conn.rs` could follow the same pattern.

### 2.2 Hard-coded Linux paths

| Path | Where |
|---|---|
| `/run/policy-engine/engine.sock` | `proto/src/lib.rs:17`, `bridge/src/bin/wallet-host.rs:18` |
| `/opt/ef-pipeline` (`INSTALL`) | `wallet/src/helper.rs:26` |
| System paths in the sandbox: read + execute `/usr`, `/lib`, `/lib64`, `/etc`, `/proc`, `/sys/devices/system/cpu`, `/dev/urandom`, `/etc/resolv.conf`'s target; read + write `/dev/shm`, `/dev/null` | `wallet/src/helper.rs:156–184` (`:149–172` on `MVP`) |
| zkAPI: `~/.local/bin`, `~/.local/share/zkapi-clientd/proof-setup`, `~/.config/zkapi-clientd`, and a list of Linux terminal emulators | `wallet/src/server_manager.rs`, `scripts/install-zkapi-clientd.sh` (on `MVP`; §7.1) |
| `/proc/<pid>/comm`, `/proc/<pid>/stat` | `wallet/src/agent.rs:251, 265` (already degrades gracefully) |
| `/dev/urandom` | `engine/src/daemon/sign.rs:99` (exists on macOS) |
| systemd unit, `useradd`, `setfacl`, `/var/lib/policy-engine`, `/etc/policy-engine/env` | `policy-engine/scripts/policy-engine.service`, `setup-engine-user.sh` |

### 2.3 Python

- The pipeline code is already portable. The one OS call, `pipeline/core/nodump.py`, skips `prctl` when not on Linux.
- `uv.lock` on `MVP_web` (with `--extra cpu`), Python 3.14. `onnxruntime` is a dependency because of the web classifier on `MVP_web`; `origin/MVP`'s lock was not checked separately:

| Platform | Result |
|---|---|
| **macOS arm64 (Apple Silicon)** | **A wheel exists for every package.** `torch` resolves to `2.15.0` from the `pytorch-cpu` index (the `+cpu` and `+cu128` variants are Linux-only); the CUDA packages are skipped by markers |
| **macOS x86_64 (Intel)** | **No wheels** for `torch 2.15.0`, `sentencepiece 0.2.3`, `onnxruntime 1.32.0`. Intel Macs can't run the pipeline as locked |
| Lowest macOS the wheels allow | **macOS 15**, set by `orjson 3.13.0`; `torch` and `onnxruntime` need 14, `pypdfium2` 13 |

- Earlier in the discussion the offline test suite was run under Python 3.12 and 3.14 on Linux with the same results (515 passed, the same 29 failing on both because they need a running engine). Nothing in the code needs 3.14. The installer is expected to bundle its own Python, so the version is not visible to users either way.

### 2.4 Sizes measured on Linux (for planning)

| Item | Size |
|---|---|
| venv with CUDA torch | 5.7 GB (3.0 GB of it `nvidia/`); the CPU extra avoids this |
| Injection classifier (`pipeline/injection/models`) | ~620 MB |
| Playwright Chromium + headless shell | ~700 MB |
| Q-LLM `qwen2.5:7b-instruct` | 4.7 GB |

---

## 3. Linux pieces and their macOS counterparts

| Job | Linux (now) | Possible macOS counterpart | Expected difficulty |
|---|---|---|---|
| Daemon at boot under its own user | systemd unit, user `policy-engine` | launchd **LaunchDaemon** (`/Library/LaunchDaemons/*.plist`) with `UserName _policyengine` | Easy |
| Create the user and group | `useradd`, `groupadd` | `dscl` / `dseditgroup` in the installer's postinstall (hidden user, UID < 500, `/usr/bin/false` shell) | Easy |
| Local channel | Unix socket | Unix socket, same code | None |
| Peer identity | `SO_PEERCRED` / `ucred` | `getpeereid()` (as `agent.rs` already does), or `LOCAL_PEERCRED` | Easy |
| Private files | 0600/0700 | Same code | None |
| Client group on the front ends | setgid `pe-clients` + `setfacl` ACL | setgid works the same; ACL via `chmod +a "user:<login> allow execute"` | Easy |
| Drop the group before starting the pipeline | `setresgid(r, r, r)` | `setregid(r, r)`, then confirm the group can't be regained (e.g. `setegid(<pe-clients gid>)` must fail) | Easy; the BSD saved-gid semantics need a test |
| No debugger attach, no core files (daemon) | `prctl(PR_SET_DUMPABLE, 0)` + `RLIMIT_CORE=0` | `ptrace(PT_DENY_ATTACH)` + `RLIMIT_CORE=0`, plus the hardened runtime (§6.2) | Easy |
| Child can't gain privileges | `PR_SET_NO_NEW_PRIVS` | No direct equivalent; the sandbox profile can allow executing only the one Python binary | Medium |
| **Pipeline sandbox** | **Landlock** | **Seatbelt** (`sandbox_init()`; what Chrome, Firefox, Bazel and Nix use) | **Hard: the main code work** |
| Daemon hardening | systemd options (`ProtectSystem=strict`, empty `CapabilityBoundingSet`, …) | No equivalent; partly the hardened runtime, optionally a Seatbelt profile for the daemon | Medium, optional |
| Paths | `/run`, `/var/lib`, `/opt`, `/etc` | e.g. `/Library/Application Support/Ownrail/…`, `/usr/local/ownrail/…` (§6.3) | Easy if paths are centralised |
| Package | `.deb` + `install.sh` | Install script and/or Homebrew tap (free), signed and notarized `.pkg` (paid) (§6) | Medium |
| Native-messaging host manifest | `/etc/opt/chrome/native-messaging-hosts/` | `/Library/Google/Chrome/NativeMessagingHosts/` (+ Edge, Brave equivalents) | Easy |
| Tesseract | apt dependency | Bundled with the pipeline, or Homebrew | Medium |
| Ollama (Q-LLM) | systemd service, usually CPU | Ollama's Mac app; uses the Metal GPU, so the 7B Q-LLM is much faster | Easy |
| `cast` | pinned Linux binary | pinned macOS binary (Foundry publishes them) | Easy |
| zkAPI programs (on `MVP`) | built per user by `install-zkapi-clientd.sh`, Linux x86_64 only | Not ported; see §7.1 | Not assessed |

---

## 4. Suggestions: code changes

### 4.1 A small platform boundary

One approach that keeps the port contained: a `platform` module (in `engine-proto`, which both front ends and the engine already depend on, or a small new crate) with one Linux and one macOS implementation behind the same functions:

```rust
// sketch only
#[cfg(target_os = "linux")] mod linux;  #[cfg(target_os = "linux")] pub use linux::*;
#[cfg(target_os = "macos")] mod macos;  #[cfg(target_os = "macos")] pub use macos::*;

pub fn peer_uid(s: &UnixStream) -> Option<u32>;   // ucred | getpeereid
pub fn harden_process();                          // prctl + rlimit | PT_DENY_ATTACH + rlimit
pub fn drop_setgid() -> anyhow::Result<()>;       // setresgid | setregid + check
pub mod paths { /* SOCKET, STATE_DIR, PIPELINE_DIR, NATIVE_HOST_DIRS, ... */ }
```

Call sites this would touch:

| File | Possible change |
|---|---|
| `engine/src/daemon/conn.rs` (`peer_user`) | `platform::peer_uid()`; the `getpwuid_r` lookup already works on macOS |
| `engine/src/daemon/mod.rs` (~167) | `platform::harden_process()` |
| `proto/src/lib.rs:17` | `DEFAULT_SOCKET` from `platform::paths` |
| `wallet/src/main.rs:192`, `bridge/src/bin/wallet-host.rs:111` | `platform::drop_setgid()` |
| `bridge/src/bin/wallet-host.rs:18` | socket path from `platform::paths` |
| `wallet/src/helper.rs` | Split the sandbox into a Linux part (today's Landlock code, unchanged) and a macOS part (Seatbelt, §4.2). `INSTALL` and the read-only path list become per-OS. Because `wallet-host` compiles this file with `#[path]`, both front ends would pick up the change at once |
| `wallet/Cargo.toml`, `bridge/Cargo.toml` | `landlock` under `[target.'cfg(target_os = "linux")'.dependencies]` |
| `wallet/src/agent.rs` | Optional: on macOS, `LOCAL_PEERPID` + `proc_pidinfo` could fill in the peer's process name where `/proc` is missing |
| `pipeline/core/nodump.py` | Optional: `ptrace(PT_DENY_ATTACH)` through `ctypes` on macOS instead of skipping |

`engine/src/lib.rs` is one of the shared files in `AGENTS.md`; declaring a module there means telling the other branch owners first and saying so in the PR.

Doing the Linux side of this refactor while shipping Linux (it is mostly moving code) would make the macOS work additive later.

### 4.2 Seatbelt sandbox for the pipeline child

The front ends already re-run themselves as a launcher (`--sandbox-exec` in `helper.rs`), apply Landlock, then `exec` Python. On macOS the launcher could call `sandbox_init()` with a profile instead. A Seatbelt sandbox persists across `exec`, like Landlock. A first profile to iterate on:

```scheme
(version 1)
(deny default)
(allow process-exec (literal "/usr/local/ownrail/pipeline/venv/bin/python3"))
(allow file-read* (subpath "/usr/local/ownrail/pipeline")   ; code, venv, models, browsers
                  (subpath "/System") (subpath "/usr/lib")
                  (literal "/dev/urandom") (literal "/private/etc/resolv.conf"))
(allow file-read* file-write* (subpath (param "SESSION")))   ; TMPDIR only
(allow network-outbound (remote tcp "localhost:11434"))       ; Ollama (Q-LLM)
(allow network-outbound (remote tcp "*:443"))                 ; OpenRouter (P-LLM), web pages
(allow mach-lookup (global-name "com.apple.dnssd.service"))   ; DNS on macOS
(allow sysctl-read)
```

What to expect:

- The minimum rule set has to be found by trial: Python, torch, onnxruntime, Tesseract and Chromium each need some extra system paths or Mach services. The sandbox's violations show in `log stream --predicate 'sender=="Sandbox"'`.
- **Chromium under the parent sandbox** is the main unknown. Playwright launches Chromium with its own sandbox off by default, which should avoid nesting problems, but this is worth testing first.
- Apple labels the `sandbox_init` / `sandbox-exec` interface deprecated but has not removed it. If it were removed, the fallback would be an XPC helper with App Sandbox entitlements (much more work).
- Tests worth porting: the child can't read the user's home, can't connect to `engine.sock`, can't write outside its session directory, can't reach ports other than the allowed ones.

### 4.3 Pipeline on macOS

| Item | Suggestion | Why |
|---|---|---|
| CPU architecture | **Apple Silicon only** | No Intel wheels for `torch`, `sentencepiece`, `onnxruntime` (§2.3) |
| Minimum macOS | **15** | Set by `orjson`'s Python 3.14 wheel; an installer check and a `doctor` check |
| Python | Bundled (uv with python-build-standalone), as planned for Linux | Independent of the user's Python |
| Tesseract | Bundled in the pipeline directory (binary, its dylibs, English traineddata) | A `.pkg` can't depend on Homebrew |
| Chromium | Downloaded by a setup step, as on Linux | Files fetched by a script carry no quarantine flag |
| Ollama | User installs Ollama's (signed) Mac app; setup checks it answers on `127.0.0.1:11434` and pulls the Q-LLM | Metal GPU acceleration |
| Install location | Root-owned, e.g. `/usr/local/ownrail/pipeline` | The existing ownership check in `helper.rs` (every path up to `/` root-owned, not group/other-writable) works unchanged |

---

## 5. How Gatekeeper treats downloaded software

This decides which distribution routes are free.

- Gatekeeper checks only files carrying the **quarantine attribute** (`com.apple.quarantine`), which the app that saved the file adds: Safari, Chrome, Mail, AirDrop, Messages. `curl`, `git` and Homebrew formulas don't add it, so software they install runs without a Gatekeeper prompt even if it isn't signed by Apple. This is how `rustup`, `foundryup` and `uv` install on Macs.
- Files installed by a `.pkg` don't inherit the quarantine attribute; only the `.pkg` itself is checked.
- On Apple Silicon every Mach-O must carry at least an **ad-hoc signature** (`codesign -s -`, no certificate). The Rust and C toolchains add one automatically when targeting arm64 macOS. It is free.
- Since macOS 15 the right-click → Open bypass for unverified downloads is gone; the user has to go to System Settings → Privacy & Security → "Open Anyway".

---

## 6. Suggestions: packaging and distribution

### 6.1 Routes

| Route | Cost | User experience | Seems suited to |
|---|---|---|---|
| **`curl \| sh` install script** (verifies GitHub attestations or checksums, then `sudo` for the system steps) | Free | One Terminal command; no Gatekeeper prompt | A free beta for technical users |
| **Own Homebrew tap** (`brew install <owner>/tap/ownrail`, then `sudo ownrail setup`) | Free | Familiar to Mac developers; no prompt | Free, Mac-native feel |
| Unsigned `.pkg` from the website | Free | Blocked; "Open Anyway" detour in System Settings | Poor for non-technical users |
| **Signed and notarized `.pkg`** (plus a Homebrew cask that installs it) | Apple Developer Program, $99/year | Normal installer, no warnings | A public release |
| Apple fee waiver | $0 if eligible | Same as notarized | Apple offers waivers to some nonprofits, educational institutions and government bodies in some countries; eligibility would need checking if the project is published under a nonprofit |

A possible sequence: a free route (script and tap) for a beta, then the notarized `.pkg` for a public release, keeping the free routes for those who prefer them.

What the free routes give up:

- No Apple malware scan or revocation; users trust only the project's domain and its own signatures.
- Whether the **hardened runtime** protections (§9) apply fully with an ad-hoc signature (`codesign -s - --options runtime`) has not been verified. Worth testing before relying on them.
- Managed or corporate Macs often allow only notarized software.

### 6.2 Signing and notarization (paid route)

- Needs: an Apple Developer Program membership (an organisation account if published under one), **Developer ID Application** and **Developer ID Installer** certificates, and an App Store Connect API key for `notarytool`.
- Every Mach-O in the package is signed with the hardened runtime and a secure timestamp, innermost first: the Rust binaries, `cast`, the bundled Python, **every `.so`/`.dylib` in the venv** (thousands; torch alone has many), and Tesseract with its dylibs.
- Python with torch usually needs the entitlements `com.apple.security.cs.allow-unsigned-executable-memory` and `com.apple.security.cs.disable-library-validation`.
- Then `productbuild --sign`, `xcrun notarytool submit --wait`, `xcrun stapler staple`.
- Signing the venv is the fiddliest step; expect several days the first time, scripted afterwards.

### 6.3 A possible on-disk layout

```
/usr/local/ownrail/bin/{policy-engine,wallet,wallet-host,cast,ownrail}   (symlinks in /usr/local/bin)
/usr/local/ownrail/pipeline/{python,venv,app,models,browsers,tesseract}  root-owned
/Library/LaunchDaemons/org.ownrail.policy-engine.plist
/Library/Application Support/Ownrail/engine/   0700 _policyengine            (store, history, keystores)
/Library/Application Support/Ownrail/run/      0750 _policyengine:_peclients (engine.sock)
/Library/Application Support/Ownrail/env       root 0600                     (network, RPC URL)
/Library/Google/Chrome/NativeMessagingHosts/com.ef.wallet.json
~/.config/wallet/models.json                   user 0600 (model settings, OpenRouter key)
```

The socket would live in a persistent directory rather than `/var/run`, because macOS clears `/var/run` at boot and launchd won't recreate a directory for a non-root daemon. The daemon already removes a stale socket before binding (`engine/src/daemon/mod.rs`, `remove_file(socket)` before `UnixListener::bind`).

### 6.4 Postinstall and LaunchDaemon (sketch)

A postinstall (root) could mirror `setup-engine-user.sh`: create `_peclients` and `_policyengine` with `dscl`; create the directories above with their owners and modes; install `wallet` and `wallet-host` as `root:_peclients` mode 2750 with `chmod +a "user:<installing user> allow execute"`; write the native-host manifests; `launchctl bootstrap system` the plist. The first policy password stays outside the socket (BUG-12), so it would be set in a separate interactive `sudo ownrail setup` step, as on Linux.

```xml
<key>Label</key><string>org.ownrail.policy-engine</string>
<key>UserName</key><string>_policyengine</string>
<key>GroupName</key><string>_peclients</string>
<key>ProgramArguments</key><array>
  <string>/usr/local/ownrail/bin/policy-engine</string><string>daemon</string>
  <string>--socket</string><string>/Library/Application Support/Ownrail/run/engine.sock</string></array>
<key>EnvironmentVariables</key><dict>
  <key>HOME</key><string>/Library/Application Support/Ownrail/engine</string>
  <key>PATH</key><string>/usr/local/ownrail/bin:/usr/bin:/bin</string></dict>
<key>RunAtLoad</key><true/><key>KeepAlive</key><true/><key>Umask</key><integer>63</integer>
```

The engine finds `cast` through `PATH` (`engine/src/cast.rs`, `Command::new("cast")`), so setting `PATH` to the package's own `bin` avoids clobbering a user's Foundry install. The same idea was suggested for the Linux unit.

### 6.5 Updates and uninstall

- Updates: a newer `.pkg`, or `brew upgrade`; a `doctor` command could say when one exists. No auto-update (decision 8).
- Since the extension updates itself from the Web Store and the packages don't, a protocol-version check at connect time (`hello`/`ready`) lets the panel say which side to update instead of failing oddly.
- Uninstall: unload the LaunchDaemon, remove files and the two users, and **ask before deleting** the engine's directory (it holds the keystores).

---

## 7. The extension on macOS

The extension itself needs no change. The installer would write the native-messaging manifest for Chrome (and Edge, Brave; their exact macOS paths are worth confirming) and could register the Web Store extension through Chrome's macOS external-extensions location so Chrome offers to enable it. The flow is the same as on Linux: the panel calls `chrome.runtime.connectNative("com.ef.wallet")`, Chrome checks `allowed_origins` and starts `wallet-host`, which connects to `engine.sock` and starts the sandboxed pipeline child; closing the panel ends `wallet-host` and the child, and the daemon keeps running.

---

### 7.1 zkAPI (on `MVP` only)

zkAPI pays for inference from a private on-chain note. It landed on `MVP` after this discussion; nothing about it was assessed or decided for macOS. The facts about how it works on Linux are in [LINUX.md](LINUX.md) §3.8. What is true today for macOS:

- `scripts/install-zkapi-clientd.sh` exits unless `uname` is Linux x86_64, and downloads the Linux Go tarball. It does not run on a Mac.
- `wallet/src/server_manager.rs` opens first funding and recovery in a terminal from a list of Linux emulators (`ptyxis`, `gnome-terminal`, `konsole`, `xfce4-terminal`, `x-terminal-emulator`). None exists on macOS, where Terminal.app is started differently.
- The zkAPI Rust modules were not type-checked for macOS (§2.1).
- Whether `zkapi-clientd` (Go) and `zkapi-walletd` (Rust) build for `darwin/arm64` is unknown; their sources are on the `zkapi-source` branch.
- If shipped on macOS, both programs are more Mach-O files to sign and notarize on the paid route (§6.2).

What the agent should raise with its developer, not decide alone: whether macOS ships without zkAPI at first (the wallet already shows it as unavailable when the programs are missing), and if not, who ports the install script and the terminal launcher, since that code belongs to the zkAPI owner.

## 8. CI

A macOS job beside the Linux one could:

- run on a `macos-15` (Apple Silicon) runner, as a second job beside the existing Linux ones in `.github/workflows/tests.yml` (which runs only for PRs into and pushes to `MVP`);
- run `cargo fmt/clippy/test --locked` (the engine's integration tests use `anvil`, which runs on macOS), the bridge workspace tests, `forge test`, `uv run pytest`, `node --test extension/tests/*.test.js`;
- build the binaries for `aarch64-apple-darwin`, the pipeline bundle with Tesseract, then (paid route) sign every Mach-O, build the `.pkg`, notarize and staple;
- attach GitHub artifact attestations, as suggested for Linux.

Secrets for the paid route: both certificates as a `.p12` imported into a temporary keychain, and the App Store Connect API key. CI exists for tests only (`.github/workflows/tests.yml`: a Python job and a Rust job on `ubuntu-latest`); nothing builds shipped artifacts yet, on either platform. A packaging workflow is part of the Linux work too ([LINUX.md](LINUX.md) §4.6).

---

## 9. Security: macOS compared with Linux

| Threat | Linux | macOS |
|---|---|---|
| User-level malware reads keystores or the store | Blocked (separate user) | Same, blocked |
| Root reads the daemon's memory | Possible | **Mostly blocked** with SIP on (default) and a hardened-runtime binary; see the ad-hoc caveat in §6.1 |
| Keylogging passwords | Easy on X11, harder on Wayland | **Harder**: keyloggers need the user's Input Monitoring or Accessibility permission, and Chrome turns on Secure Input in password fields. For the TUI, Terminal's "Secure Keyboard Entry" could be recommended |
| Pipeline sandbox | Landlock (maintained kernel feature) | Seatbelt (strong, public API labelled deprecated) |
| Daemon hardening | Rich systemd options | Fewer |
| Fake `sudo` in the user's shell config | Possible | Same |
| Stolen machine | Safe only with LUKS | FileVault is on for most Macs |

Overall about as safe as Linux, better in a few places; the main macOS weakness is depending on a deprecated sandbox interface. If adopted, these points belong in `docs/policy-engine/INADEQUACIES.md`.

---

## 10. Rough effort and a possible order

For one experienced developer, on top of the Linux release:

| Step | Rough effort |
|---|---|
| Platform functions for macOS (peer ID, process hardening, group drop, paths) | 2–4 days |
| **Seatbelt sandbox and its tests** | 1–2 weeks |
| Pipeline bundle for macOS (Python, venv, Tesseract) | 3–5 days |
| Packaging: script and tap (free), or signed `.pkg` + postinstall + LaunchDaemon + notarization in CI (paid) | ~1 week free route; 1–2 weeks paid route the first time |
| Native host and extension registration, `doctor` checks | 2–3 days |
| Clean-Mac testing: install, onboard, sepolia payment, reboot, upgrade, uninstall | 3–5 days |
| **Total** | **about 4–6 weeks** |

These estimates were made before zkAPI landed and don't include it.

A possible order: the Linux release with the platform boundary first; then the Seatbelt sandbox, because it is the one real technical unknown and the rest depends on it working; enrolling in the Apple Developer Program early if the paid route is chosen (approval can take days). A Mac is needed for development; CI alone is not enough to debug the sandbox.

### Open questions worth answering first

None of these is decided. Questions 1–4 are technical and can be answered by testing on a Mac. Questions 5–8 are choices: the agent should work out what each depends on (cost, effort, which users it excludes, security impact) and put them, with those parameters, to its developer, who decides or takes them to the owner. Record each answer in §1 with the date and who decided.

1. Does Chromium (through Playwright) run inside the Seatbelt-sandboxed pipeline child?
2. Do hardened-runtime protections hold with an ad-hoc signature, or only with Developer ID?
3. Does `setregid(r, r)` on macOS clear the saved set-group-ID, or is an extra step needed?
4. Exact macOS native-messaging manifest paths for Edge and Brave.
5. Fee-waiver eligibility, if the project is published under a nonprofit.
6. Whether pinning an older `orjson` (or another Python version) would lower the macOS 15 floor, if older macOS matters.
7. Free route (script or Homebrew tap) or paid route (notarized `.pkg`), and when (§6.1).
8. zkAPI on macOS: left out at first, or ported (§7.1).
9. Who does the Linux side of the platform boundary (§4.1), which touches the shared file `engine/src/lib.rs`: the Linux packaging developer, the macOS one, or the code owners? See [HANDOFF.md](HANDOFF.md) §4.

---

## 11. Reproducing the macOS type check on Linux

```bash
rustup target add aarch64-apple-darwin
```

A stub compiler and archiver (they only create the requested output files; nothing is compiled or linked):

```sh
# cc stub
out=""; while [ $# -gt 0 ]; do case "$1" in -o) out="$2"; shift;; esac; shift; done
[ -n "$out" ] && : > "$out"; exit 0
```

```sh
# ar stub
for a in "$@"; do case "$a" in *.a) printf '!<arch>\n' > "$a"; exit 0;; esac; done; exit 0
```

```bash
cd policy-engine && CC_aarch64_apple_darwin=/path/to/cc-stub AR_aarch64_apple_darwin=/path/to/ar-stub cargo check -p policy-engine -p engine-proto --all-targets --target aarch64-apple-darwin
```

The `wallet` check needs `landlock` moved under a Linux-only `[target]` table first (it was done in a throwaway copy of the workspace). Use a copy outside `/tmp` if `/tmp` is a small tmpfs, and exclude nested `target/` directories from the copy.

The wheel check read `uv.lock` with `tomllib` and looked, per package with binary wheels, for a `macosx_*_arm64` / `x86_64` / `universal2` wheel tagged `cp314`, `cp3x-abi3` or `py3`.
