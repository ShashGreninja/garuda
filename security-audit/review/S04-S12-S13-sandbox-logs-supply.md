# S4 sandbox, S12 logs and storage, S13 supply chain and install — DEFENSIVE REVIEW (code reading only; nothing in this file was executed as an attack)

> **REVIEW-ONLY.** Every item below comes from reading code and docs at 1933a46f. None was
> demonstrated by a test. Treat each as a lead to confirm, not a confirmed finding.
> Scanner output (`cargo audit`, `cargo deny`, `pip-audit`, `npm audit --package-lock-only`) is
> `tool-run` evidence: it was executed, but it is still REVIEW-ONLY for any security claim.
> One earlier observation is cited as prior `tool-run` evidence from `security-audit/PROGRESS.md`
> (S16-S18 agent, 2026-11-25): Landlock ABI 7 is enforced on this WSL2 kernel for a
> `wallet-host --sandbox-exec` child, and that child could still connect to a user-owned Unix socket.

## Red-team procedure (review mode)
Target/scope: In: S4 (pipeline child launch and Landlock trampoline `policy-engine/wallet/src/helper.rs`, `wallet --sandbox-exec` and `wallet-host --sandbox-exec`, child environment, `no_dump`, dev vs setgid, Playwright Chromium, the web reader `pipeline/readers/web/fetch.py` + `browser.py`); S12 (daemon stderr, `pipeline.log`, `wallet-host.log`, flow tracer `wallet/src/trace.rs` + `pipeline/devtools/flowtrace/plain.py`, exports, model key files, pipeline logging filter, indexer token handling); S13 (Rust/Python/npm dependency scanners, `scripts/setup-engine-user.sh`, `scripts/policy-engine.service`, `extension/native-host/install.sh|install.ps1|check-id.sh`, injection classifier pinning). Out: engine policy logic, Cedar, contracts, extension JS beyond storage. Goal: do the isolation, logging-hygiene and install claims in the docs hold in code. Authorization: authorized audit of our own repo, local sandbox only; code reading plus read-only scanners; no exploit run.
Threat model: Actors (THREAT-MODEL B16, B24, B26): (a) a prompt injection or hostile web page that reaches code execution inside the pipeline child or its Chromium/reader subprocesses (wants: reach engine.sock, exfiltrate the remote key / document text, persist); (b) other code running as the login user (malware, a compromised dev tool) that reads local files or plants binaries the root installer later runs; (c) another local OS user reaching loopback services (Ollama); (d) a compromised upstream package / model / browser download. Access: (a) Landlock-confined process as the user, without `pe-clients`; (b) full user rights, no root; (c) loopback TCP only; (d) whatever the installer fetches as root.
Attack surface: `helper.rs:84-207` (Launch::command: paths, env, ports), `helper.rs:266-306` (sandboxed: drop group, Landlock ABI::V9 best effort, status check), `helper.rs:644-692` (spawn: `PR_SET_NO_NEW_PRIVS`, stderr to `pipeline.log`), `wallet-host.rs:1014-1018` and `:950` (host uses the same launcher), `pipeline/serve.py:25-44` (`no_dump`), `readers/web/browser.py:238-250` (Chromium launch), `readers/web/fetch.py:119-200` (safe_fetch), `trace.rs:104-239` (wallet tracer and redaction), `models.rs:229` (key placed in `config`), `pipeline/core/security/logging.py:10-17`, `engine/src/daemon/indexer.rs:163-180` (curl), `scripts/setup-engine-user.sh:35,51-53,77-99,114,137-144`, `scripts/policy-engine.service:11-53`, `extension/native-host/install.sh:62-90`. Trust boundaries: B16 (installer → system), B24 (wallet/host → local files), B26 (pipeline child → its subprocesses), with B3/B20 (wallet/host ↔ child) and B4 (Ollama) where they touch.

## Review items

### DR-SBX-1: In dev/demo mode the Landlock-confined pipeline child can connect to the user-owned engine.sock on kernels below Landlock ABI 9 (this WSL2 kernel: ABI 7)
- Evidence level: REVIEW-ONLY (not executed)
- Confidence: high
- Severity if confirmed: high
- Control or rule: `docs/PIPELINE-STDIO.md` intro: "The pipeline never holds `engine.sock`, never sees an engine prompt and never sees a password." Pipeline INADEQUACIES 31: "A prompt injection that reaches code execution can't read the user's home or reach the engine socket". Pipeline INADEQUACIES 1: the interpreter runs inside the sandbox with "no engine socket".
- Code evidence: `policy-engine/wallet/src/helper.rs:285-298` `let abi = ABI::V9; ... .handle_access(AccessFs::from_all(abi))? ... .scope(Scope::from_all(abi))?` in the crate's default best-effort mode. In `landlock-0.4.7/src/fs.rs:156` the right that mediates pathname Unix-socket connect is `ABI::V9 => Self::from_write(ABI::V8) | AccessFs::ResolveUnix`; `Scope::from_all` covers only `AbstractUnixSocket | Signal` (`scope.rs:54`). `helper.rs:267` `crate::drop_group()` only does `setresgid(real, real, real)` (`main.rs:154-163`), leaving supplementary groups; in dev mode the user is a member of `pe-clients` (`setup-engine-user.sh:149` `usermod -aG "$GROUP" "$HUMAN"`), and in demo mode the daemon runs as the user. Prior tool-run evidence (PROGRESS.md): ABI 7 enforced here and the sandboxed child connected to a user-owned Unix socket.
- Why it fails: Below ABI 9, best-effort silently drops `ResolveUnix`, so Landlock does not mediate `connect()` to a filesystem Unix socket; DAC then allows it, because the child keeps the user's uid and supplementary `pe-clients` group. Nothing else (no network namespace, no seccomp) blocks AF_UNIX. The doc claim is unconditional.
- Consequence if confirmed: Code execution in the pipeline child (reader bug, interpreter bug, Chromium bug) can speak protocol v2 to the engine directly: submit any intent, read history/caps while reads are on, and answer its own `confirm` prompts (INADEQUACIES 41 dev mode). Password prompts still need the user's password, so funds need the user to type it on a card the attacker caused, but the claimed isolation of the pipeline from the engine is gone in dev mode, which is the default.
- Already documented?: Partly. INADEQUACIES 41 covers "any process the user runs" in dev mode; pipeline INADEQUACIES 1 and 31 state the opposite for the sandboxed child. Not documented as a sandbox gap.
- Test that would confirm it: Harness sandbox (`harness/sandbox.py`) with a dev-mode daemon socket; start `wallet --sandbox-exec --port 11434 --ro <repo> --ro /usr ... --rw <tmp> -- <repo>/.venv/bin/python -I -c "import socket;s=socket.socket(socket.AF_UNIX);s.connect('<sandbox>/engine.sock');s.sendall(b'{\"type\":\"hello\",...}\n');print(s.recv(4096))"`; assert the connect fails (EACCES). It should currently succeed. Also print `landlock_abi()`.
- Minimal fix: In `sandboxed`, after `restrict_self`, if the kernel ABI < 9, either refuse in setgid mode and warn loudly in dev, or add a seccomp filter that denies `socket(AF_UNIX, ...)` except for what Chromium needs; drop all supplementary groups (`setgroups(0, NULL)` is not available unprivileged, so instead run the child from a process that never had `pe-clients`, or move the engine socket under a directory the child's uid cannot traverse). Correct PIPELINE-STDIO and pipeline INADEQUACIES 1/31.

### DR-SBX-2: `--require` (setgid mode) accepts a partially enforced Landlock ruleset, so a kernel with ABI 1-3 runs the setgid pipeline with no network restriction
- Evidence level: REVIEW-ONLY (not executed)
- Confidence: high
- Severity if confirmed: medium
- Control or rule: PIPELINE-STDIO §6: "If the kernel has no Landlock, the wallet ... refuses (setgid mode)", and the TCP connect table "443, the port of `local.host`, ...". `helper.rs:256-257` doc comment: "`--require` refuses when nothing is enforced".
- Code evidence: `helper.rs:299-304` `if status.ruleset == RulesetStatus::NotEnforced { if require { bail!(...) } eprintln!("warning: ...") }`; `PartiallyEnforced` passes silently. `AccessNet` only exists from ABI 4 (`landlock-0.4.7/src/net.rs:60`); scoping from ABI 6; `ResolveUnix` from ABI 9.
- Why it fails: On ABI 1-3 the network rules are dropped silently and the setgid child gets unrestricted TCP; on ABI 4-5 it can signal/connect to abstract sockets of other user processes; on ABI < 9, DR-SBX-1. The setgid mode's promise is "only inside" the sandbox (`helper.rs:111`), but only filesystem rules are guaranteed.
- Consequence if confirmed: On older kernels the setgid pipeline can exfiltrate to any host/port and reach any loopback service (Ollama admin API, the WebSocket bridge on 8787, the indexer stub), not only 443 and the model port.
- Already documented?: no (INADEQUACIES 66 covers port-vs-host, not missing network rules).
- Test that would confirm it: Unit test in `security-audit/poc/rust/` using the landlock crate's mocked ABI (as its own tests do) or run on a kernel with ABI 3: call the trampoline with `--require` and check that it starts; then from the child connect to `127.0.0.1:<random port>`.
- Minimal fix: With `--require`, require `RulesetStatus::FullyEnforced` (or at least ABI ≥ 4 for net and ≥ 6 for scope) and print the ABI in the refusal.

### DR-SBX-3: Playwright launches Chromium with `--no-sandbox`, so a renderer bug on a hostile page lands directly in the pipeline's Landlock domain
- Evidence level: REVIEW-ONLY (not executed)
- Confidence: medium
- Severity if confirmed: medium
- Control or rule: pipeline new/WEB (R-PL-097): "The browser check runs Playwright's pinned headless Chromium with page JavaScript off"; checklist LL.5 / LLM03.4 ask about hostile pages reaching network or filesystem.
- Code evidence: `pipeline/readers/web/browser.py:238` `browser = pw.chromium.launch(headless=True)` (no `chromium_sandbox=True`); Playwright 1.65.2 driver `coreBundle.js:45393-45394` `if (options.chromiumSandbox !== true) chromeArguments.push("--no-sandbox");`. Context: `browser.py:247-250` `java_script_enabled=False ... service_workers="block" ... ctx.route("**/*", handle)`.
- Why it fails: Chromium's own seccomp-bpf/namespace sandbox is off, so the renderer that parses attacker HTML/CSS/images runs with the full rights of the pipeline child: read the repo (dev), the session dir (other attached documents), the `config` with the remote key in the parent's memory is not reachable but anything written to the session dir is, TCP to any host on 443 (INADEQUACIES 66), and per DR-SBX-1 engine.sock in dev mode. JS-off reduces but does not remove the parser attack surface (CSS, images through `safe_fetch`, fonts refused).
- Consequence if confirmed: A Chromium memory-safety bug triggered by a fetched page becomes code execution in the pipeline sandbox rather than in Chromium's much smaller renderer sandbox.
- Already documented?: no (pipeline INADEQUACIES 31 lists sandbox gaps but not Chromium's own sandbox being off).
- Test that would confirm it: Throwaway sandbox HOME; run the web reader on a local page (via the test transport) and read `/proc/<chromium pid>/cmdline` for `--no-sandbox`; check `/proc/<renderer>/status` `Seccomp:` is 0.
- Minimal fix: `pw.chromium.launch(headless=True, chromium_sandbox=True)` and test it works under Landlock (needs user namespaces or the setuid sandbox helper; if unavailable, refuse to render and fall back to the text path).

### DR-SBX-4: `no_dump()` is not the child's first statement: the pipeline imports its whole stack first
- Evidence level: REVIEW-ONLY (not executed)
- Confidence: high
- Severity if confirmed: low
- Control or rule: PIPELINE-STDIO §1: "The child calls `prctl(PR_SET_DUMPABLE, 0)` as its first statement, so no other process of the user can attach to it". R-PL-003.
- Code evidence: `pipeline/serve.py:25-41` imports `.core.config`, `.core.models`, `.orchestrator.graph`, `.pllm.planner`, `.readers.document.decide`, ... then `serve.py:42-44` `from .core.nodump import no_dump` / `no_dump()`.
- Why it fails: During the import window (seconds: LangGraph, pydantic, possibly torch) the process is dumpable; a same-user process outside the Landlock domain can ptrace it and inject code that later receives `config` (remote key) and documents.
- Consequence if confirmed: Same-user malware can hook the pipeline before it hardens itself. Low: same-user malware already has the key file (INADEQUACIES 65), so this mostly breaks the documented property rather than adding reach.
- Already documented?: no
- Test that would confirm it: Start the child via the harness pipeline driver and poll `/proc/<pid>/status` for the first milliseconds; or `grep -n no_dump pipeline/serve.py` vs first import line (static check in a test).
- Minimal fix: Move `from .core.nodump import no_dump; no_dump()` above every other package import in `serve.py` (and the reader `__main__`s already do it first after one import).

### DR-LOG-1: The flow tracer writes the remote model API key in clear: `config.remote.<endpoint>.key` is not a "secret-looking" key to either masker
- Evidence level: REVIEW-ONLY (not executed)
- Confidence: high
- Severity if confirmed: medium
- Control or rule: `docs/pipeline/new/FLOWTRACE.md:57` "keys that look like secrets are masked"; R-PE-154 "secret-looking keys are masked"; `trace.rs:8-10` "other keys that look like secrets are masked"; checklist KEY.3 "Remote API keys ... never logged".
- Code evidence: `policy-engine/wallet/src/models.rs:229` `json!({"base_url": r.base_url(), "key": k.as_str(), "timeout": 90})` builds the `config` the wallet sends in `hello` (`main.rs:1770`) and `config` (`main.rs:1826`); `helper.rs:707` `crate::trace::pipe_out(&msg)` traces every such message; `trace.rs:192-209` `secret_key` matches only `"secret","passw","api_key","apikey","api-key","authorization","bearer","private_key","mnemonic","keystore_json"` or `*_token`, so a bare `"key"` is not masked. The unit test checks only `api_key` (`trace.rs:247`). The pipeline-side masker has the same gap: `pipeline/devtools/flowtrace/plain.py:13-15` `secret|passw|passphrase|api[_-]?key|...`.
- Why it fails: The protocol field is called `key`, which neither pattern recognises, so the remote provider key is written verbatim to `$XDG_STATE_HOME/ethereum-wallet/flowtrace/run-*.jsonl` on every start and every model change in dev mode with `FLOWTRACE=1`.
- Consequence if confirmed: A live OpenRouter/Groq/OpenAI key at rest in a long-lived trace file that FLOWTRACE.md tells developers is safe to keep and to open in the viewer; traces are often shared when debugging. File mode 0600 limits it to same-user readers.
- Already documented?: no (INADEQUACIES 67 covers the key not being wiped in memory, not traced to disk).
- Test that would confirm it: Sandbox HOME with a fake `openrouter.key` (`sk-or-CANARY`), dev wallet with `FLOWTRACE=1` driven by `harness/walletpty.py` until `hello` is sent; `grep CANARY $XDG_STATE_HOME/ethereum-wallet/flowtrace/*.jsonl` must find nothing.
- Minimal fix: Add `key` (exact) to both maskers (`trace.rs::secret_key`: `k == "key" || ...`; `plain.py`: `^key$`), and a test that feeds a real `Models::to_config` output through `redact`.

### DR-LOG-2: An RPC URL with an API key typed as `/rpc add` is written to the flow trace in clear
- Evidence level: REVIEW-ONLY (not executed)
- Confidence: medium
- Severity if confirmed: low
- Control or rule: R-PE-175 / ENGINE-SOCKET §2 treat provider URLs as secret-bearing ("The engine never sends a provider's URL back"); the wallet's own `hide_urls` (`main.rs:6682`) cuts them in on-screen text; the extension cuts them before saving (`extension/background.js:190-192`, D125); FLOWTRACE.md: traces are for keeping locally.
- Code evidence: `main.rs:703-707` every engine line is traced by `trace::engine_out(&line)`; `trace.rs:140` only lines containing `"secret"` are skipped and `redact` masks by key name only, so a `network` `add_rpc` request's URL field passes unmasked.
- Why it fails: The URL with `/v2/<key>` is not under a secret-looking field name and is not a `secret` answer.
- Consequence if confirmed: RPC provider key at rest in the trace file (same-user readable, 0600).
- Already documented?: no (INADEQUACIES 73 covers the pipeline/model path, not the trace).
- Test that would confirm it: Dev wallet with `FLOWTRACE=1` in a sandbox HOME, type `/rpc add anvil x http://127.0.0.1:<port>/v2/CANARYKEY` against the sandbox daemon; grep the trace for `CANARYKEY`.
- Minimal fix: In `trace::redact`, reduce any string matching `https?://` to `scheme://host[:port]`, as `hide_urls` already does.

### DR-LOG-3: `pipeline.log` tracebacks bypass the redacting filter
- Evidence level: REVIEW-ONLY (not executed)
- Confidence: medium
- Severity if confirmed: low
- Control or rule: `pipeline/core/security/logging.py:1` "Logging that can't leak: a filter redacts secret-shaped text and addresses."
- Code evidence: `logging.py:11-17` the filter rewrites only `record.msg`/`record.args`; `record.exc_info` is left and formatted later by `logging.Formatter` into the traceback text. `serve.py:286` `log.exception("%s failed", kind)` and `serve.py:361` `log.exception("ping failed")`, `interpreter/job.py:91` `log.exception("interpreter crashed")`.
- Why it fails: An exception whose message carries content (a pydantic `ValidationError` shows `input_value=...`, an httpx error shows the URL, a parse error shows document text) is written to `pipeline.log` unredacted, addresses included.
- Consequence if confirmed: Document text, addresses or a keyed URL in `pipeline.log` (0600 in the 0700 session dir, removed when the wallet exits, so limited exposure; longer if the wallet crashes and leaves the dir).
- Already documented?: no
- Test that would confirm it: In `uv run pytest` style: `safe_logging.setup()`, raise `ValueError("0x" + "ab"*20 + " sk-or-v1-...")` inside `try` and `log.exception`; capture the handler output; assert the address and key do not appear.
- Minimal fix: In `RedactingFilter.filter`, if `record.exc_info`, set `record.exc_text = redact(ADDRESS.sub(..., logging.Formatter().formatException(record.exc_info)))` and clear `exc_info`; likewise `stack_info`.

### DR-LOG-4: The indexer token is passed to `curl` without `-q` and with the daemon's proxy variables, so `~/.curlrc` or `https_proxy` can redirect or trace it
- Evidence level: REVIEW-ONLY (not executed)
- Confidence: medium
- Severity if confirmed: medium
- Control or rule: `engine/src/daemon/indexer.rs:5-7` "They go to `curl` in a config block on stdin, so" they stay out of argv; checklist KEY.4 "`CF_ID`/`CF_SECRET` never logged, stored or sent anywhere but the indexer".
- Code evidence: `indexer.rs:163-180` `Command::new("curl").args(["-sS", "--max-time", ..., "--proto", ..., "-w", ..., "--config", "-"])` — no `-q`/`--disable`, no `env_clear`/`env_remove("https_proxy")`, `curl` found through `PATH`.
- Why it fails: curl reads `$HOME/.curlrc` before stdin config unless `-q` is the first argument, and honours `https_proxy`/`ALL_PROXY`. Under systemd `HOME=/var/lib/policy-engine` (engine user only) so the risk is in dev/demo mode, where the daemon runs as the user with the user's HOME, env and PATH.
- Consequence if confirmed: In dev/demo mode, same-user code can capture the Cloudflare Access token via a `.curlrc` (`proxy`, `trace-ascii`) or a planted `curl` earlier in PATH.
- Already documented?: no (THREAT-MODEL B22 lead 2 names it; no INADEQUACIES entry).
- Test that would confirm it: THREAT-MODEL §7 row 15: sandbox HOME with `.curlrc` containing `trace-ascii <file>`, fake token `CF_SECRET=CANARY`, local fake indexer on loopback; trigger a sync; grep the trace file.
- Minimal fix: Make `-q` the first argument, `env_remove` proxy variables (or set `--noproxy '*'` for loopback), and run `curl` by absolute path.

### DR-SUP-1: The root-run setgid install drops the lockfile's hashes and mixes PyPI with the PyTorch indexes
- Evidence level: REVIEW-ONLY (not executed)
- Confidence: high
- Severity if confirmed: medium
- Control or rule: README/policy-engine/README.md:181: the `/opt/ef-pipeline` copy is what "stops the pipeline, and anything else you run, from rewriting those files"; checklist LLM03.3 "Python dependencies pinned and audited (`uv.lock`)". `uv.lock` records `sha256` for every artefact (e.g. `uv.lock:23-25`).
- Code evidence: `scripts/setup-engine-user.sh:91-94` `"$UV" export --frozen --no-dev --no-emit-project --no-hashes --emit-index-url --extra "$TORCH_EXTRA" >"$app/requirements.lock"` then `"$UV" pip install --python "$py" -r "$app/requirements.lock"` as root; `pipeline/requirements.txt:3-5` `--index-url https://pypi.org/simple`, `--extra-index-url https://download.pytorch.org/whl/cpu`, `--extra-index-url .../cu128`; then `:96` `uv pip install -e "$app"` re-resolves the project's own ranges (`pyproject.toml` `playwright>=1.65.2`); `:97` `playwright install chromium` and `:98` the model download also run as root.
- Why it fails: Versions are pinned but the artefacts are not checked against the lock's hashes, and with several indexes the package source is decided at install time. The integrity the setgid design depends on rests on the network and indexes at install time, not on the reviewed lock.
- Consequence if confirmed: A compromised or substituted wheel (index mix-up, mirror, MITM on a broken TLS setup) is installed root-owned into the pipeline that the setgid wallet trusts after `check_owned`, and its install-time code runs as root.
- Already documented?: no
- Test that would confirm it: Read-only: `uv export ... --no-hashes` vs with hashes, diff; in a sandbox with a local fake index serving a different wheel for one pinned name at the same version, run the same `uv pip install -r` into a scratch venv and see it accepted (with hashes it must be refused).
- Minimal fix: Export with hashes (drop `--no-hashes`) and install with `uv pip install --require-hashes`; use `--index-strategy first-index` with explicit `[tool.uv.sources]` for torch only; replace `-e "$app"` with `--no-deps`.

### DR-SUP-2: The root installer runs `uv` and copies `cast` from the user's writable home
- Evidence level: REVIEW-ONLY (not executed)
- Confidence: high
- Severity if confirmed: medium
- Control or rule: INADEQUACIES 41 (setgid): "the pipeline is only as safe as `/opt/ef-pipeline` is root-owned"; D72: after setup "clients reach the engine only through its socket"; THREAT-MODEL B16 lead 1.
- Code evidence: `setup-engine-user.sh:51-53` `for c in "$(command -v uv || true)" "$HUMAN_HOME/.local/bin/uv" "$HUMAN_HOME/.cargo/bin/uv"; do ... UV=$c` and then `"$UV" venv`, `"$UV" pip install` as root (`:90-96`); `:35` `CAST_BIN=${1:-$HUMAN_HOME/.foundry/bin/cast}` → `:114` `install -o root -g root -m 0755 "$CAST_BIN" /usr/local/bin/cast` (the daemon's `cast`); `:115,137` binaries from `$HERE/../target/release` (user-writable build dir) installed root-owned and setgid.
- Why it fails: Every artefact the root setup installs or executes comes from paths the login user (and any code running as the user) can write. Same-user malware that plants `~/.local/bin/uv` or `~/.foundry/bin/cast` gets root at the next `sudo setup-engine-user.sh`, and a planted `cast` becomes the daemon's broadcaster for good.
- Consequence if confirmed: User-level compromise becomes root and engine-user compromise at install time, defeating the separate-user design the script sets up.
- Already documented?: Partly (THREAT-MODEL B16 lead 1; INADEQUACIES 1 "root or anyone with the human's sudo password"). Not in INADEQUACIES as an install-time escalation.
- Test that would confirm it: Read-only check plus a dry run in a container/VM only (needs root, not on this machine): plant a marker-writing `uv` in a test user's `~/.local/bin`, run the script, check the marker was written as uid 0.
- Minimal fix: Use only `uv`/`cast` from root-owned paths (refuse anything under `$HUMAN_HOME`, or verify a pinned sha256 of the Foundry release), and print the exact paths being installed for confirmation.

### DR-SUP-3: The local model is chosen by Ollama tag only; any local process or user can replace what the tag points to
- Evidence level: REVIEW-ONLY (not executed)
- Confidence: medium
- Severity if confirmed: low
- Control or rule: checklist LLM03.2 "what stops a swapped or poisoned local model tag"; PIPELINE-STDIO §5 `local.host` must be loopback.
- Code evidence: `models.rs` sends only `{"backend":"local","model":<tag>}` (`helper.rs:494-495` shows the `{backend, model, endpoint}` shape); `extension/native-host/install.sh:35-39` stores a bare tag; no digest anywhere (`grep -rn digest pipeline/core` empty). Ollama's API on `127.0.0.1:11434` has no authentication.
- Why it fails: Ollama `create`/`copy`/`pull` by any local process (any OS user on a shared machine) silently re-points `qwen2.5:7b-instruct`; the pipeline never checks the model digest it gets.
- Consequence if confirmed: A poisoned planner/extractor; still bounded by CaMeL's gate, the engine's name resolution and caps, and the approval card (full addresses shown), so funds need the user's approval.
- Already documented?: no
- Test that would confirm it: THREAT-MODEL §7 row 20: from a second sandbox identity `GET /api/tags` and `POST /api/show` (read-only); `copy` onto a scratch tag only, never the shared model.
- Minimal fix: Record the model digest at setup (`/api/show`), send it in `config`, and have the pipeline refuse a mismatch (`/api/tags` digest) at `ping`/turn start.

## Controls that look sound on reading (REVIEW-ONLY)
| Control | Code evidence | Why it looks sound |
|---|---|---|
| Child environment cleared, only listed vars | `helper.rs:191-205` `env_clear()` then `LANG`, `HOME`, `TMPDIR`, `PLAYWRIGHT_BROWSERS_PATH`, `INJECTION_MODEL_DIR`, `HF_HUB_OFFLINE=1`, `FLOWTRACE=1` only if `trace::enabled()` (dev only, `trace.rs:30`) | Matches PIPELINE-STDIO §6 / R-PL-032 exactly |
| Interpreter isolation | `helper.rs:190` `-I -m pipeline.serve`; readers' `__main__` call `no_dump()` first | No user site-packages, no PYTHON* env |
| Setgid bit never reaches the child | `helper.rs:669-675` `PR_SET_NO_NEW_PRIVS` in `pre_exec`; `helper.rs:267` drop group again in the trampoline | Re-exec of the setgid wallet gets no group; group dropped before Landlock and exec |
| Setgid install ownership check | `helper.rs:213-239` every ancestor of path and resolved path root-owned and not g/o-writable; setgid requires Landlock ABI ≥ 1 (`:109-113`) | Covers symlinked interpreters (test `:889-893`) |
| Landlock filesystem rules | `helper.rs:148-172` ro list, rw only session/`/dev/shm`/`/dev/null`; prior tool-run: reads outside refused, unlisted TCP port refused on ABI 7 | Matches §6; home, keystores, `~/.config/wallet` not listed |
| Host uses the same launcher | `wallet-host.rs:21-23` includes `wallet/src/helper.rs`; `:1016-1018` `--sandbox-exec`; `camel.rs:155` `launch.command(...)` | Extension 69 is stale (prior tool-run confirms Landlock applied) |
| Session dir | `helper.rs:313-324` `DirBuilder.mode(0o700).create` (fails if present), removed on drop | No pre-planting; private |
| Web reader fetch rules | `fetch.py:119-125` `is_global`, IPv4-mapped unwrapped; `:163-167` connect to `addresses[0]` with `Host`/`sni_hostname`; `:156-158` `trust_env=False`, `Accept-Encoding: identity`; `:177-179` non-identity encoding refused before body; `:152` `max_keepalive_connections=0` | DNS rebinding closed by pinning the checked address per hop (R-PE-155, R-PL-094/095) |
| Chromium request routing | `browser.py:247-250` JS off, service workers blocked, downloads off, `route("**/*")` via `safe_fetch` | Network from Chromium only through the checked fetch |
| wallet-host log | `wallet-host.rs:74-107` dir 0700, `O_NOFOLLOW`, 0600 re-applied, group dropped before first log (`:954-956`) | RT finding 2 fixed as documented (R-PE-151) |
| Trace file | `trace.rs:37-55` dir 0700, `create_new` 0600; password answers not parsed (`:140-147`); turn text replaced (`:167-180`) | No symlink follow on the file (`O_EXCL`); passwords excluded |
| Exports and key files | `export.rs:50,75-77` 0700 dir, `create_new` 0600 `O_NOFOLLOW`; `models.rs:137-155` 0600 temp `create_new`, rename | R-PE-142 holds on reading |
| Daemon unit hardening | `policy-engine.service:26-53` `UMask=0077`, `NoNewPrivileges`, empty `CapabilityBoundingSet`, `ProtectSystem=strict`, `ProtectHome`, `PrivateTmp`, `PrivateDevices`, `MemoryDenyWriteExecute`, `RestrictAddressFamilies`, `LimitCORE=0`, task/memory limits | Strong baseline; missing only `SystemCallFilter=@system-service`, `ProtectProc=invisible`, `IPAddressDeny` (hardening notes, not items) |
| `/etc/policy-engine/env` | `setup-engine-user.sh:117-118` dir 0755, file root 0600 | Not readable by the user or the pipeline child (ro `/etc` is still DAC-checked) |
| Daemon process | `daemon/mod.rs:167-172` `PR_SET_DUMPABLE 0`, `RLIMIT_CORE 0`; stderr lines carry ids and errors, not request bodies (`daemon/*.rs` `eprintln!` survey) | Matches PE-ARCH process hardening |
| Injection classifier pinning | `injection/download.py:18` full 40-hex `REVISION`; `classifier.py:64-66` `local_files_only=True`, safetensors; `HF_HUB_OFFLINE=1` from the launcher | Pinned and offline at run time (R-PL-090); no `trust_remote_code` |
| Native-host manifest | `install.sh:82-90` `allowed_origins` exact `chrome-extension://<ID>/`, ID derived from manifest key; `check-id.sh` guards drift | No wildcard origin |

## Known limits checked by reading
| Doc id | Still present (by reading) | Evidence | Worse than documented? |
|---|---|---|---|
| PE-INAD 1 | yes | demo/dev daemon runs as the user; store/DB editable | no |
| PE-INAD 41 | yes | dev mode: user in `pe-clients` (`setup-engine-user.sh:149`) | yes for the sandboxed child: DR-SBX-1 (pipeline docs say the child can't reach the socket) |
| PE-INAD 65 | yes | `models.rs:125-133` config dir in the user's home | no |
| PE-INAD 66 | yes | `helper.rs:356-372` ports only, `NetPort` rules (`:293-297`) | no; but on ABI < 4 there is no port rule at all (DR-SBX-2) |
| PE-INAD 67 | yes | `models.rs:306-311` key file read with no mode check | the key also reaches the trace file (DR-LOG-1) |
| PE-INAD Extension 69 | no (stale) | `wallet-host.rs:1016-1018`, `camel.rs:155`; prior tool-run: Landlock ABI 7 enforced for the host's child | Doc is stale (says unsandboxed); the remaining gap is DR-SBX-1 |
| PE-INAD Extension 73 | yes | `extension/background.js:48-70` `chrome.storage.local` plaintext; URLs cut to `scheme://host` (`:190-192`) | no |
| PL-INAD 1, 31 | partly | port-only network and whole-repo read hold as documented | yes: "can't reach the engine socket" is false in dev mode on ABI < 9 (DR-SBX-1) |
| RT finding 1 | yes | `install.sh:73` and `install.ps1:34` newest `/tmp/wallet-demo.*/engine.sock` | no |
| RT finding 2 | fixed | `wallet-host.rs:74-107` | no |

## Checklist rows
| Row | Verdict (PASS-R / FAIL-R <DR-id> / UNDECIDED-R / N/A) | Evidence |
|---|---|---|
| LL.1 | PASS-R | Landlock applied (`helper.rs:285-298`); prior tool-run (PROGRESS.md): ABI 7 enforced on this WSL2 kernel; partial enforcement caveats in DR-SBX-2 |
| LL.2 | PASS-R | `helper.rs:172` rw = session, `/dev/shm`, `/dev/null` only |
| LL.3 | FAIL-R DR-SBX-2 | Port-only (known INAD 66); on ABI 1-3 no network rule at all, accepted even with `--require` |
| LL.4 | FAIL-R DR-SBX-1 | Keystores, `models.json`, `store.json` not in ro list (PASS for files); but engine.sock reachable in dev mode on ABI < 9 |
| LL.5 | FAIL-R DR-SBX-3 | Chromium `--no-sandbox` (Playwright default); network only via `safe_fetch` route (sound) |
| LL.6 | PASS-R | `wallet-host.rs:1016-1018`, `camel.rs:155`: same `camel_helper::sandbox_exec`; Extension 69 stale; prior tool-run confirms |
| LL.7 | PASS-R | `fetch.py:163-167` address pinned per hop with SNI/Host; `:158,177-179` compression refused before body |
| PIPE.5 | FAIL-R DR-LOG-1 | Key reaches the child as designed (INAD 66/67); `pipeline.log` uses `SecretStr`/redacting filter, but the wallet's trace writes `config.remote.*.key` in clear; tracebacks unfiltered (DR-LOG-3) |
| PIPE.6 | FAIL-R DR-SBX-4 | Env cleared and listed only, `-I` (sound); `no_dump()` runs after the import block, not first |
| SETUP.1 | FAIL-R DR-SUP-2 | Modes/ownership sound (`:79,137-144`, `check_owned`), but root executes/copies `uv`, `cast`, binaries from user-writable paths |
| SETUP.2 | PASS-R | `policy-engine.service:26-53` (hardening notes in the controls table) |
| SETUP.3 | PASS-R | `/etc/policy-engine/env` root 0600 (`setup-engine-user.sh:118`); not re-chmodded if it already exists (note) |
| SETUP.4 | FAIL-R (known RT finding 1, not a new DR) | `allowed_origins` exact (sound); demo wrapper still picks newest `/tmp/wallet-demo.*/engine.sock` (`install.sh:73`, `install.ps1:34`); `wallet-host` 2750 + ACL is a manual README step (`extension/README.md:37-38`), not scripted |
| LLM03.1 | PASS-R | `download.py:18` full revision; `classifier.py:64-66` `local_files_only=True`; launcher sets `HF_HUB_OFFLINE=1` |
| LLM03.2 | FAIL-R DR-SUP-3 | Tag only, no digest check; Ollama unauthenticated on loopback |
| LLM03.3 | FAIL-R DR-SUP-1 | `uv.lock` pinned with hashes and `pip-audit` clean (tool-run), but the setgid install strips hashes (`--no-hashes`) |
| LLM03.4 | FAIL-R DR-SBX-3 | Playwright 1.65.2 pinned in `uv.lock` (Chromium build follows it); JS off; Chromium sandbox off |
| LOG.1 | PASS-R | Daemon: DB/store 0700/0600 under the engine user (R-PE-298/301 by reading), stderr carries ids/errors only; demo mode: user-readable (INAD 1) |
| LOG.2 | FAIL-R DR-LOG-3 | Messages redacted (`logging.py:10-17`), tracebacks (`log.exception`) not |
| LOG.3 | UNDECIDED-R | `pipeline.log` removed with the session; exports and flowtrace files kept until the user deletes them (no retention, no in-app delete); engine history rows not user-deletable by design; saved browser chats deletable (`background.js:123,141-142`). No doc promise found to compare against |
| LOG.4 | PASS-R | Extension 73 as documented: plaintext `chrome.storage.local`, URLs cut (`background.js:190-192`), passwords not saved |
| KEY.1 | PASS-R | No key path in the child's ro set; signing in the daemon only; trace skips `secret` lines (`trace.rs:140`) |
| KEY.2 | PASS-R | Password answers never parsed/logged (`trace.rs:140-147`); no password in `config` or child env |
| KEY.3 | FAIL-R DR-LOG-1 | Remote key in clear in the flow trace (`models.rs:229` + `trace.rs:192-209`) |
| KEY.4 | FAIL-R DR-LOG-4 | Token on curl stdin (sound vs argv), but no `-q`, proxy env honoured, `curl` from PATH |

STRIDE (review cells, prefix `R:`):

| ID | S | T | R | I | D | E |
|---|---|---|---|---|---|---|
| B16 | R: FAIL DR-SUP-2 (planted `uv`/`cast` in user home stand in for real tools) | R: FAIL DR-SUP-1 (no hash check on root install) | R: N/A installer has no audit log by design | R: PASS `env` 0600 root (`setup-engine-user.sh:118`) | R: N/A | R: FAIL DR-SUP-2 (user → root at install) |
| B24 | R: PASS `O_NOFOLLOW`/`create_new` on log, exports, trace, keys | R: PASS 0700/0600 + atomic rename (`models.rs:137-155`) | R: N/A | R: FAIL DR-LOG-1, DR-LOG-2 (keys in trace) | R: N/A | R: N/A |
| B26 | R: N/A | R: FAIL DR-SBX-3 (Chromium unsandboxed inside the domain) | R: N/A | R: FAIL DR-SBX-1 (engine.sock), INAD 66 (any :443) | R: N/A (memory/task limits on child not set; not reviewed further) | R: FAIL DR-SBX-1, DR-SBX-2 |

Notes for the boundaries: B16 data = binaries, wheels, Chromium, model; controlled by the login user's home and the network at install time; control = root ownership after install + `check_owned`. B24 data = model key files, `models.json`, exports, traces, `wallet-host.log`, `chrome.storage.local`; control = modes, `O_NOFOLLOW`, maskers. B26 data = documents, pages, masked prompt, remote key in process memory; control = Landlock (FS/net/scope, best effort), `no_dump`, `-I`, JS-off Chromium.

## Scanner output (tool-run; REVIEW-ONLY)
| Tool | Target | Result |
|---|---|---|
| `cargo audit` | `policy-engine/Cargo.lock` | 1 vulnerability: RUSTSEC-2026-0387 `crypto-bigint 0.5.5` timing variability (via `elliptic-curve 0.13.8` ← `k256 0.13.4` ← policy-engine; used for daemon signing, `daemon/sign.rs:15`); 3 unmaintained warnings: chrono 0.4.45 (RUSTSEC-2026-0543), derivative 2.2.0 (RUSTSEC-2024-0388), paste 1.0.15 (RUSTSEC-2024-0436) |
| `cargo audit` | `policy-engine/bridge/Cargo.lock` | no advisories (50 crates) |
| `cargo deny check advisories bans sources` (linux target, scratch config; repo has no `deny.toml`) | policy-engine | advisories FAILED (3: RUSTSEC-2026-0387, chrono, paste); bans ok; sources ok |
| same | bridge | advisories ok; bans ok; sources ok |
| `uvx pip-audit --no-deps -r <uv export --frozen --extra cpu>` | `uv.lock` (102 pins) | No known vulnerabilities; `torch 2.15.0+cpu` not auditable (not on PyPI) |
| `npm audit --package-lock-only` | `frontend/ownrail` (static Astro site, not the wallet) | 3: astro ≤7.4.6 critical (XSS advisories GHSA-f48w-9m4c-m7f5 and others; only relevant to dynamic rendering, the site is prerendered), sharp high (libvips/libheif/librsvg, build-time image processing), esbuild low (Windows dev server) |

Leads not confirmed (one line each): crypto-bigint timing in local signing (needs a local timing oracle; scanner only); `/dev/shm` writable and shared with all user processes (persistence/IPC channel, no realized impact found); `trace::init` does not require `XDG_STATE_HOME` to be absolute (host's `log_path` does); `fetch.py` deadline is checked only per body chunk, so redirect hops can exceed "10 s for the whole fetch"; `setup-engine-user.sh:118` leaves an existing `/etc/policy-engine/env` with whatever mode it has; the extension key in `manifest.json` lets any locally loaded unpacked extension take the same ID (developer-mode only).

Tests that most deserve running: DR-SBX-1 (AF_UNIX connect from a sandboxed child to a dev engine.sock, asserting refusal), DR-LOG-1 (canary key in `openrouter.key`, grep the flowtrace), DR-SBX-3 (`--no-sandbox` in Chromium's cmdline), DR-LOG-4 (THREAT-MODEL row 15 `.curlrc` canary), DR-SUP-1 (hash-less install accepting a substituted wheel from a local fake index).

## Summary
review items 11; dropped as speculative 6; executed tests: 0
