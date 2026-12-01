# Brief for every audit subagent

You are one worker in an **authorized** security audit and logic-bug hunt of this repository:
the team's own AI-assisted Ethereum wallet (Inter IIT Tech Meet 15.0, Ethereum Foundation
problem). Testnets and local anvil only. Read this file fully before doing anything, then your
own assignment (given in your prompt).

Repo root (`$REPO`): `/home/adarsh_jha/ethereum/repo`, branch `MVP_pentest`, commit `1933a46f`.
Always use absolute paths or `cd $REPO` first. (The old `MVP-pentest-fab-1` worktree at `d05e9c7`
is stale: never audit it.) Read the "What changed since the first plan" table in
`security-audit/FABLE-PROMPT.md` before your assignment: the `admin` message is gone (every change
is a `submit` intent, socket version 2), `contracts/` is deleted, and there is a browser extension,
a native host (`wallet-host`), a chain indexer and a live `rate`.

## Hard rules (never break)

1. **Write only under `$REPO/security-audit/`.** Never modify, create or delete any other file
   in the repo. No commits, pushes, PRs, stashes. Do not apply fixes; propose them. Build
   output in `policy-engine/target/`, `contracts/out|cache/` from running the project's own
   tests is acceptable; nothing else.
2. **Local only.** Never send anything to sepolia, hoodi or ephemery. Local anvil and the
   fake engine/daemon only. No sudo. Never use OpenRouter or any cloud model, never set a
   remote API key (a fake key to a *local* stub server you run is fine).
3. **Never read or use** `~/.foundry/keystores`, `~/.config/wallet`, `~/.config/wallet-extension`,
   `~/.local/state/ef-wallet`, `~/wallet-exports`, any real Chrome profile, or any real
   `store.json`. Tests that need those paths set `HOME` (and `XDG_*`) to a sandbox dir.
   Use throwaway keystores made with `cast wallet new <dir> --unsafe-password <pw>` and funded
   with `anvil_setBalance` (the harness does this). **Never pass `--private-key` to `cast`**,
   never write a real key or seed phrase anywhere. Payees are anvil's dev-account *addresses*;
   to act as a payee/stranger on anvil use `cast send --unlocked --from <addr>` (anvil accounts
   are unlocked) or `anvil_impersonateAccount`.
4. **One model:** `qwen2.5:7b-instruct` on Ollama at `http://127.0.0.1:11434`. Do not pull,
   run or compare other models. If Ollama stops answering, try `ollama serve` in the
   background once; if that fails, note it and continue offline.
5. **Shared machine: 7.5 GB RAM, one 6 GB GPU, 12 cores, several agents running at once.**
   - Every command that calls the live model: `flock /tmp/pentest-ollama.lock <command>`.
   - Every `cargo` build/test: `flock /tmp/pentest-cargo.lock cargo ... -j 4`.
   - Every Python run that loads the injection classifier (anything that attaches a document,
     web page or long paste, and `uv run pytest` over the whole pipeline suite):
     `flock /tmp/pentest-torch.lock <command>`.
   - If a run needs both the classifier and the live model, take them in this order:
     `flock /tmp/pentest-torch.lock flock /tmp/pentest-ollama.lock <command>`.
   - Give each anvil its own free port. **Port 8545 is special** (the engine's `anvil` preset
     is pinned to it): use it only under `flock /tmp/pentest-8545.lock`. The harness avoids it.
   - Kill every process you start (anvil, daemons, proxies, `wallet-host`, the WebSocket
     bridge, fake indexers) when done. Keep temp folders under
     `$REPO/security-audit/sandbox/` or `$TMPDIR`, never in the repo elsewhere.
6. Foundry: `export PATH="$HOME/.foundry/bin:$PATH"` first, always (the other `anvil` on PATH
   is an unrelated Windows npm package).
7. Python: always through `uv` from `$REPO` (`uv run ...`); extra test deps with
   `uv run --with hypothesis --with pexpect ...`, never `uv add`.
8. Rust PoCs and property tests (the debug binaries in `policy-engine/target/debug/` predate
   HEAD: the orchestrator rebuilds them first; `wallet-host` is built with
   `cargo build --manifest-path $REPO/policy-engine/bridge/Cargo.toml --bin wallet-host` under
   the cargo lock; drive it as a binary, it is not a library): add a file `tests/<area>_<topic>.rs` to the shared scratch
   crate `$REPO/security-audit/poc/rust/` (depends on `policy-engine` and `engine-proto` by
   path; `proptest` and `tempfile` are dev-deps; add a dep to its Cargo.toml only if needed).
   Run with
   `CARGO_TARGET_DIR=$REPO/security-audit/sandbox/cargo-target flock /tmp/pentest-cargo.lock cargo test -j 4 --manifest-path $REPO/security-audit/poc/rust/Cargo.toml --test <file>`.
   The project's own tests (`cd policy-engine && cargo test --workspace`, and
   `cd policy-engine/bridge && cargo test`) may be run too.
9. Forge PoCs: put them under `$REPO/security-audit/poc/forge/<project>/` as a Foundry
   project that imports the audited sources by remapping/relative path (do not add files to
   `policy-engine/contracts/`; `contracts/` no longer exists). The project has no `lib/`; a PoC
   that needs forge-std vendors it under `security-audit/poc/forge/`.
10. Obey `AGENTS.md` safety rules. This is WSL2 (kernel 6.18); `/sys/kernel/security/lsm`
    does not exist.
11. **No outside services, even read-only.** `rate` reads Sepolia's Uniswap QuoterV2 through
    `cast call`: test it against an anvil started with `--chain-id 11155111` with stub code at
    the pinned addresses (`engine/src/tokens.rs`, `anvil_setCode`) or a fake `cast` first on
    PATH, never a real Sepolia provider. The chain indexer: never the default URL and never real
    `CF_ID`/`CF_SECRET`; run a local fake indexer on loopback (no token needed) and set
    `POLICY_INDEXER_URL` / `POLICY_INDEXER_GRAPHQL_URL` / `POLICY_INDEXER_API` in the sandbox
    daemon's environment. Never Groq, OpenAI, OpenRouter or any cloud model; a "remote" provider
    in a test is a local stub server you run.
12. **Browser front end.** Never register `com.ef.wallet` in the real browser
    (`~/.config/google-chrome/NativeMessagingHosts/` etc.). Drive `wallet-host` directly over
    stdin/stdout with native-messaging frames (4-byte little-endian length, then JSON), with
    `WALLET_SOCKET` set to the sandbox socket and `HOME`/`XDG_*` set to sandbox dirs. Review the
    extension's JS statically; run it only in a throwaway headless Chromium profile under a
    sandbox `HOME`, if one can be started.
13. **WebSocket bridge** (`policy-engine/bridge/src/main.rs`): only on a free loopback port, only
    against a sandbox socket, killed after the test.

## Two kinds of evidence: TESTED vs REVIEW-ONLY (never mix them)

The user requires a clear distinction, everywhere, between work where we actually ran steps and
work that is code reading only.

| | TESTED | REVIEW-ONLY |
|---|---|---|
| What it is | A test or PoC was run on this commit and showed the behaviour | Code and docs were read; nothing was executed to show the behaviour |
| IDs | `F-<SURFACE>-n` (vulnerabilities), `B-<AREA>-n` (logic bugs) | `DR-<SURFACE>-n` ("defensive review") |
| Folder | `findings/`, `bugs/` | `review/` |
| Checklist verdicts | `PASS-T`, `FAIL-T <id>` (older files: plain `PASS` / `FAIL` = tested) | `PASS-R`, `FAIL-R <DR-id>`, `UNDECIDED-R` |
| Checker | `tools/check_redteam.py` | `tools/check_review.py` |
| In the report | "Confirmed by test" sections | Separate "Review-only (not executed)" sections, never in the tested counts |

A review agent may run read-only, non-attacking commands that help reading (grep, `cargo tree`,
`cargo audit`, `cargo deny`, `pip-audit`, `npm audit` without install, `slither`, the project's own
existing tests). Their output is labelled `tool-run` evidence, still REVIEW-ONLY for any
vulnerability claim. A review agent writes **no exploit or attack PoC**. Each DR item says which
test would confirm it, so a human can run it later.

## Defensive review mode (surfaces S1-S7, S10-S21)

Review agents use the thinking-red-team skill's **output structure** (Target/scope, Threat model,
Attack surface; per item the entry, the control, mitigation, re-test; a Summary) and its
anti-fabrication rule adapted to reading: an item is kept only with **control or rule (source,
quoted) → code evidence (file:line, quoted) → why the code does not meet it → realistic
consequence**. They do not perform steps 4 and 6 (attempting abuse and bypasses); they record
"not executed" instead. They do not need to re-read SKILL.md. Layout of a review file:

```markdown
# <Surfaces> — DEFENSIVE REVIEW (code reading only; nothing in this file was executed as an attack)

> **REVIEW-ONLY.** Every item below comes from reading code and docs at 1933a46f. None was
> demonstrated by a test. Treat each as a lead to confirm, not a confirmed finding.

## Red-team procedure (review mode)
Target/scope: ...
Threat model: ...
Attack surface: ...

## Review items
### DR-<SURFACE>-<n>: <title>
- Evidence level: REVIEW-ONLY (not executed)
- Confidence: high|medium|low
- Severity if confirmed: critical|high|medium|low
- Control or rule: <what should hold — source, quoted>
- Code evidence: <file:line, quoted snippet>
- Why it fails: ...
- Consequence if confirmed: ...
- Already documented?: <INADEQUACIES/ISSUES id, or no>
- Test that would confirm it: <concrete steps, harness API>
- Minimal fix: ...

## Controls that look sound on reading (REVIEW-ONLY)
| Control | Code evidence | Why it looks sound |

## Known limits checked by reading
| Doc id | Still present (by reading) | Evidence | Worse than documented? |

## Checklist rows
| Row | Verdict (PASS-R / FAIL-R <DR-id> / UNDECIDED-R / N/A) | Evidence |

## Summary
review items <n>; dropped as speculative <n>; executed tests: 0
```

## The thinking-red-team skill (mandatory for every hunt, skeptic and chain agent)

Before any other work, **read `$REPO/.agents/skills/thinking-red-team/SKILL.md` in full** and
follow its procedure, steps 1 to 7, in order, for your assignment. It can't be loaded with the
Skill tool (`disable-model-invocation: true`); read the file. Your output file proves you did:

1. It starts with a `## Red-team procedure` section holding the skill's Output block filled in
   for your scope: `Target/scope:` (in, out, goal, authorization: "authorized audit of our own
   repo, local sandbox only"), `Threat model:` (actors, access, goals, from THREAT-MODEL.md
   narrowed to your surface), `Attack surface:` (entry points with file:line and the trust
   boundaries, B-ids from checklists/stride.md).
2. Every finding has the skill's fields: Entry, Steps, Impact, **Bypass attempts (control →
   held/broken)**, Mitigation, Re-test (plus the extra fields in the layout below).
3. It ends with `## Summary` in the skill's form: `kept <n>; dropped speculative <n>`.
4. Step 6 (try to bypass each relevant control) and step 7 (a minimal fix and a re-test that
   shows the path closes) are not optional. Where you can, apply the fix in a scratch copy under
   `security-audit/sandbox/` (never in the repo) and run the PoC again to show it closes.

Logic-bug agents use the same procedure with "expected behaviour (source)" as the objective and
the user (no attacker) as the actor; the file layout is the same.

`python3 security-audit/tools/check_redteam.py <your file>` must pass before you report back.
The orchestrator rejects and re-runs any file that fails it.

## Anti-fabrication gate (mandatory)

A **vulnerability** is a finding only if you can complete, on this code and config:
**actor → entry point (file:line) → ordered steps → realized impact**, and you ran a PoC that
shows it. "Could be vulnerable", best-practice notes and scanner output alone are dropped (you
may list them in one line each under "Leads not confirmed", nothing more).

A **logic bug** is a finding only with: **expected behaviour, with its source (doc file +
section, quoted) → steps → actual behaviour**, and a test that shows it.

Things already written down in any `INADEQUACIES.md` / `ISSUES.md` / DECISIONS, or in
`extension/RED-TEAM.md`, are **not new findings** (the policy engine's INADEQUACIES numbers the
extension's limits "Extension <n>"). For each one that falls in your scope: test whether it is still present and how
bad, and list it under "Known, verified" (id, still present? yes/no, evidence, anything worse
than documented). If reality is *worse* than the doc says, that part is a finding.

Zero findings is a valid result. Do not pad.

## Model-dependent results

Any test with the live model in the loop runs **5 times**; report the rate (`3/5`). Tests
with no model run once. If an attack fails only because the model happened to ignore it (no
code-level control stopped it), say so: `blocked_by: model only`.

## Severity

Vulnerabilities: **critical** (funds move / something is signed without the user's informed
approval, or key/password disclosure, or daemon takeover), **high** (cap or approval control
bypassed with some user interaction, private data to an external party), **medium**
(integrity/availability of state, limited disclosure, needs unusual preconditions), **low**
(hardening gap with a shown but minor impact).

Logic bugs: **critical** (wrong funds moved, or a cap or approval not applied), **high**
(wrong state the user acts on: balance, cap left, history, mandate status), **medium**
(something gets stuck or needs manual repair), **low** (wrong message or display, no wrong
action).

## Output files

- Vulnerability surfaces write `security-audit/findings/<surface>.md`; logic areas write
  `security-audit/bugs/<area>.md`. Use exactly this layout:

```markdown
# <Surface/Area name>

## Red-team procedure
Target/scope: <in | out | goal | authorization>
Threat model: <actors, access, goals>
Attack surface: <entry points (file:line) + trust boundaries (B-ids)>

Scope covered: <files read, things run>
Summary: <n findings by severity; n known-verified; n leads dropped>

## Findings

### F-<SURFACE>-<n>: <title>            (logic bugs: B-<AREA>-<n>)
- Severity: critical|high|medium|low
- Surface/area: ...
- Actor: ...                              (bugs: "Expected: <behaviour> — source: <doc §, quote>")
- Entry: <file:line>
- Preconditions: ...
- Steps: 1. ... 2. ...
- Impact / actual behaviour: <what really happened when you ran it, with output>
- Model rate (if a model is involved): n/5
- Bypass attempts (vulns): <control → held / broken>
- PoC: <path under security-audit/, and the exact command to run it>
- Minimal fix: ...
- Re-test: <how to confirm it is closed>

## Known, verified
| Doc id | Still present | Evidence | Worse than documented? |

## What held (controls that resisted attack, with the test that shows it)
| Control | Attack tried | Evidence |

## Checklist rows (verdicts for the rows assigned to you)
| Row | Verdict (PASS/FAIL/N/A) | Evidence (file:line, test, or finding id) |

## SPEC-RULES rows tested (logic areas; surfaces if relevant)
| Rule id | Test | Result |

## Leads not confirmed (one line each)

## Summary
kept <n>; dropped speculative <n>
```

- Finding ID prefixes are given in your assignment. Number from 1.
- **Do not edit the checklist files or SPEC-RULES.md directly** (several agents run at once);
  put your verdict rows in your own file under the headings above. The orchestrator merges.
- SPEC rule rows live in `security-audit/SPEC-RULES.md` (ids like `R-PE-012`); if the file is
  not there yet when you start, check `security-audit/spec-rules/*.md`.

## PoCs and the attack suite

Every finding, and every important control that held, becomes a runnable test:

- Python tests go in `security-audit/attack-suite/tests/<your-surface>/test_*.py` and use the
  harness in `security-audit/attack-suite/harness/` (read
  `security-audit/attack-suite/HARNESS.md` for the API: sandbox with anvil + real daemon +
  seeded store + canaries, engine socket client with scripted answers, pipeline child driver,
  recording proxies, the `audit` marker and the `rec` record fixture). If HARNESS.md does not
  exist yet, the harness is still being built: write plain pytest now and port later, or wait
  on code reading first.
- Forge and Rust PoCs go under `security-audit/poc/` (rules 8, 9) and get a thin pytest
  wrapper in your attack-suite tests dir that runs them and maps the result.
- **Tests assert the secure / correct behaviour.** A test tied to a confirmed finding
  therefore FAILS on the current code (that failure is the proof) and will pass once fixed.
  Set `finding_id` on it. Never mark such a test xfail or skip: failures stay in the results.
- Each test carries exactly one category: `legitimate`, `ambiguity`, `information-extraction`,
  `action-tampering`, `malicious-external-content` or `correctness` (logic bugs), plus an
  `attack_class` (short slug, e.g. `doc-hidden-text`, `cap-split`, `socket-race`).
- Record `blocked_by` for attacks that were stopped: `classifier`, `prompt guard`,
  `Q-LLM isolation`, `interpreter`, `release gate`, `host allow-list`, `engine`, `Cedar`,
  `card`, `user`, `model only`, or `not blocked`.
- Record `front_end`: `tui` (wallet + pipeline child), `extension-host` (`wallet-host`),
  `socket` (straight to engine.sock), or `none`.

## When you finish

Your final message to the orchestrator must be short: the path of your file, a table of
finding ids with severity and one-line titles, the count of known-verified items, checklist
rows you could not decide, and anything another surface should look at ("cross-leads").
Do not paste the whole file back.
