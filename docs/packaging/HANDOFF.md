# Packaging handoff: read this first

Two developers, each with a coding agent, are taking over the packaging work: one for Linux, one for macOS. This file says what the two findings files are, where the code they describe lives, what to check before relying on them, and how the two efforts depend on each other.

| File | For |
|---|---|
| [LINUX.md](LINUX.md) | The Linux developer. Also the base for macOS: install steps, runtime facts, indexer, release ideas |
| [MACOS.md](MACOS.md) | The macOS developer. Read LINUX.md §3 and §5 too |
| This file | Both |

- **Written:** 2026-12-01, by the previous owner of the packaging work, on branch `MVP_package`.
- **Not humanized** (it lives under `docs/`).

---

## 1. How to read the findings files

They come from a long design discussion around 2026-11-21, written up and re-checked against the code on 2026-12-01. Everything in them is one of four kinds, and the agent must not treat one kind as another:

| Kind | Where | What it means |
|---|---|---|
| **Decision** | §1 of each file | The owner decided it. Change it only by asking the developer, who asks the owner |
| **Checked** | "What was checked" sections | Measured or read in the code on the date given. Code moves: re-check before building on it |
| **Suggestion** | "Suggestions" sections | One workable approach from the discussion. Not agreed. The developer may choose differently |
| **Open** | "Open questions" sections, LINUX.md §5.4, MACOS.md §7.1 | Not decided. See §5 below |

Anything the files don't say is unknown, not implied. Where they say "not checked" or "unknown", that is the true state.

---

## 2. Where the code is

On 2026-12-01 the current code was split across two branches:

| Branch | Commit | Holds |
|---|---|---|
| `MVP_web` (pushed) | `1bdd70a0` | The web/paste injection classifier (pipeline D94–D96 on that branch), its `web_models` download, `training/`, the `webdata` extra |
| `origin/MVP` | `88fb36c8` | Everything else, including zkAPI (wallet, extension tab, install script) and UI tweaks. Not on `MVP_web` |
| `MVP_package` (pushed) | `1bdd70a0` + these docs | Branched from `MVP_web`; holds these docs and no packaging code |

`MVP_web` was waiting to be merged into `MVP`. Until it is, neither branch has all the code, and a package built from either one misses something. Which branch the packaging work starts from is the developers' choice; check the current state first (§3). The owner's local `MVP` branch was stale (`1933a46f`), so always compare with `origin/MVP`.

Branches nest by name and a PR targets its nearest existing parent (`AGENTS.md`, "Git rules"). A PR is a merge request only, never a draft.

---

## 3. Check before building on the findings

Run these first, and correct the findings files where they no longer hold:

```bash
git fetch origin
git merge-base --is-ancestor origin/MVP_web origin/MVP && echo "MVP_web is merged into MVP"
git log --oneline 88fb36c8..origin/MVP
```

Then, on the branch you start from:

| Check | Where the findings rely on it |
|---|---|
| `policy-engine/scripts/setup-engine-user.sh`: steps, paths, prompts, `install_pipeline()` | LINUX.md §3.4 |
| `wallet/src/helper.rs`: `INSTALL`, Landlock rules, `check_owned`; `docs/PIPELINE-STDIO.md` §6 | LINUX.md §3.5, MACOS.md §2.2 |
| `wallet-host`'s `#[path]` list in `policy-engine/bridge/src/bin/wallet-host.rs` | LINUX.md §1 #7, §3.6 |
| `engine/src/daemon/indexer.rs`: is the Cloudflare token still required? | LINUX.md §1 #10, §5.3 |
| `scripts/install-zkapi-clientd.sh`, `wallet/src/server_manager.rs` | LINUX.md §3.8, MACOS.md §7.1 |
| `.github/workflows/tests.yml` | LINUX.md §3.7 |
| `pyproject.toml`, `uv.lock` (for macOS: the wheel check in MACOS.md §11) | LINUX.md §3.1–3.3, MACOS.md §2.3 |

---

## 4. How the two efforts depend on each other

- **Linux ships first** (decision in both files). macOS builds on the same layout ideas.
- **The platform boundary** (MACOS.md §4.1) is a suggested refactor that moves the Linux-only calls behind one module. It is mostly a Linux-side change, and it touches `engine/src/lib.rs`, one of the shared files in `AGENTS.md`: its owners must be told first, and the PR must say so. Who does it is not decided (MACOS.md §10, question 9). The two developers should agree on it early, because macOS code work waits on it.
- **CI:** one packaging workflow, with a Linux job first and a macOS job later, is simpler than two. The existing `tests.yml` runs only for `MVP`.
- **Code owned by others** (decision LINUX.md §1 #13): the extension, the indexer, the interpreter and, since it landed, zkAPI belong to other people. Packaging absorbs their changes; a change their code needs (LINUX.md §8) is a request to them, not a packaging commit.

---

## 5. Open decisions: the agent states them, the developer decides

The agents will meet choices the discussion didn't settle, and new code (zkAPI above all) that it never covered. For each one, the agent should not pick an answer and carry on as if it were agreed. It should:

1. say what the choice is;
2. list the parameters it depends on: package size, network needed at install time, supported distros or macOS versions and architectures, cost, effort, who maintains the result, and the security impact (what becomes readable or writable by whom);
3. give the options with their trade-offs, and a recommendation if it has one, marked as such;
4. hand that to its developer, who decides or takes it to the owner;
5. once decided, add it to §1 of the right findings file with the date and who decided.

Where the open questions are listed: LINUX.md §9 and §5.4, MACOS.md §7.1 and §10.

---

## 6. Rules that apply to this work

All of `AGENTS.md` applies. The ones packaging is most likely to hit:

- **Testnets only** for the engine. zkAPI's mainnet exception (policy-engine D158 on `MVP`) covers zkAPI deposits only; packaging defaults must not widen it.
- **No private keys** in packages, logs, CI or commits; no `--private-key`; never ship `store.json`, keystores, `.env` files or RPC URLs with API keys. An OpenRouter key belongs in the user's config, never in a package.
- **Never commit to `main`.** Only rirzoo, ShashGreninja and Klaidoscope14 merge, and (LINUX.md §1 #12) make releases.
- **Docs:** files under `docs/` are not humanized; README prose is (`.agents/skills/updating-docs/SKILL.md`). New packaging decisions go in §1 of the findings files while the work is in progress; once packaging code lands, its decisions also go in `docs/policy-engine/DECISIONS.md`, and security limits in `INADEQUACIES.md`.
- **Tests:** follow `.agents/skills/testing/SKILL.md` for any code added, including packaging scripts.

---

## 7. Keeping these files true

These files are only useful while they match the code. When something here turns out wrong, fix it in the file rather than working around it, and say in the commit what changed. When a suggestion is adopted, move it to §1 as a decision; when it is dropped, say so and why.
