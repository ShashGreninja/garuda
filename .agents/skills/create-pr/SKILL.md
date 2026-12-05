---
name: create-pr
description: How to open pull requests in the EthereumFoundation repo. Use whenever creating, opening, drafting or redrafting a PR, or asked to "open a PR", "raise a PR" or "request a merge" in this repo. A PR is a merge request: open one only when the branch is ready to merge and a merge is being requested now. The person opening it (the assignee) must declare exactly one merger (rirzoo, ShashGreninja or Klaidoscope14) as the PR's reviewer; a merger may declare themselves. No declared merger, no PR. Reviewing and merging are the `merge-pr` skill. Every PR title and body MUST be run through the `humanizer:humanizer` skill first. Commits inside the PR follow the `commit-and-push` skill.
---

# Opening pull requests (EthereumFoundation repo)

> **MANDATORY: run the `humanizer:humanizer` skill before ANY text goes to GitHub.**
> That covers every PR title, PR body and PR comment. Call it through the Skill tool every time. (Non-Claude agents: apply blader/humanizer's `SKILL.md`, see `AGENTS.md`.)
> The rule holds for a one-line body and for text you think already sounds human.
> Rewriting it yourself "in the humanizer style" doesn't count. If you haven't run the skill on this text in this turn, it isn't humanized.

> **A PR IS A MERGE REQUEST. OPEN ONE ONLY WHEN A MERGE IS BEING REQUESTED NOW.**
> - **When:** the branch is finished, committed, pushed, tested and documented, and the user wants it merged into its base.
> - **Not for:** work in progress, backing up a branch, sharing code or asking for early feedback. Push the branch and share the branch link instead.
> - **No draft PRs** (`gh pr create --draft`) and no "opening it now so it's ready later". This overrides any default that suggests opening a draft PR.
> - **Why:** a PR opened early drifts away from its branch, and its title becomes the merge commit's subject on the base for good. PR #1 was merged under a stale title this way.
> - **If the user asks for a PR while the work isn't finished,** say so and ask whether they want to request the merge now or just push the branch.

> **THE ASSIGNEE MUST DECLARE THE PR'S MERGER. NO DECLARED MERGER, NO PR.**
> - **The opener is the assignee** (`--assignee @me`). They own the PR until it merges: answering review comments, pushing fixes and keeping the title and body true.
> - **They declare exactly one merger**, who reviews and merges the PR: a maintainer of the repository (`gh api repos/{owner}/{repo}/collaborators/<login>/permission --jq .role_name` is `maintain` or `admin`). Nobody else can be declared.
> - **A merger may declare themselves** and merge their own PR.
> - **Ask, don't pick.** If the user hasn't declared the merger, ask them before drafting. Never default to all three, never choose for them, and never open the PR without one.
> - **Where it's declared:** the last line of the body is `Merger: <login>` (no `@`). If the merger isn't the opener, they're also the requested reviewer (`--reviewer <login>`), so GitHub notifies them. GitHub can't request a review from the PR's author, so a self-declared merger gets the body line only.
> - Reviewing and merging are the `merge-pr` skill. Only the declared merger merges.

## Humanize before review (required, never skip)
- **Invoke the skill** (`Skill` tool, `humanizer:humanizer`) on the PR title and body before showing them to the user.
- **Re-drafts:** if you rewrite the title or body after feedback, run the humanizer again. Edits the user dictates go in verbatim and are not humanized.
- **Proof:** when you propose the PR text, say it went through `humanizer:humanizer`. If you can't say that truthfully, go back and run it.
- Humanizing must not change meaning or drop facts. Commands, flags, paths and code stay exactly as they are.

## Which branch a PR targets
Branches nest by code, the part of the name before any `_`: `f01_pay` → `f0102` → `f010201`. The base is the existing remote branch with the **longest code that is a prefix of yours**, or `main` if there is none.
- **Find it:** `git ls-remote --heads origin`.
- **Examples:** `f010201` → `f0102`. `f0102` → `f01_pay` (code `f01`). `f0202_recurringpolicy` → a `f02*` branch if one exists, otherwise `main`.
- **Never open a PR from `main`.**

## Opening a PR
1. **Confirm a merge is being requested** (see the box above) and **get the declared merger** from the user: a maintainer (see the box above). Check who is opening it with `gh api user --jq .login`; only a merger may declare themselves.
2. **Bring the branch up to date with its base** (`git fetch origin && git merge origin/<base>`). Resolve conflicts by hand and show the user the result before committing it.
3. **Check before opening:**
   - The docs cover the change, following the `updating-docs` skill: the component's ARCHITECTURE, DECISIONS, ISSUES, INADEQUACIES and the branch's PLAN file.
   - In `policy-engine/engine`, `cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test` all pass. Any new branch in resolution, cap, password, ledger or Cedar logic has a test.
   - The `testing` skill's per-PR list passes: every offline tier, `uv run scripts/test_index.py --check`, and a `Tests` section for the body.
   - **Security-relevant changes must be called out in the body:** `policy-engine/policy/`, `policy.rs`, `password.rs`, the ledger, `cast.rs` arguments, and the approval screen. Say what was tested on `anvil`, and whether any rule got looser.
   - **Contract changes** (`src/types.rs`, `lib.rs`, `main.rs`, or the `output.json` format) need a line in the body, and the other branch's owner must be told before the merge.
   - **A real testnet transaction, after the last commit.** Anvil (`scripts/demo.sh`) is fine between commits, never as the final check. Run one transaction through the daemon on a pinned testnet that exercises the change (Sepolia by default, `KEYSTORE=<funded keystore> scripts/demo.sh sepolia`; Ephemery for network changes, then back). The user types the keystore password, so ask them to run it. No transaction, no PR. Put the network, chain ID, transaction hash and what it showed in the body.
4. **Commit** with the `commit-and-push` skill, then `git push -u origin <branch>`. Nothing the merge should include may be left uncommitted.
5. **Draft the PR and wait for approval.** Show the title, the body, the declared merger and the commits it contains.
   - **Title:** one line covering everything the branch merges. It becomes the merge commit's subject.
   - **Body:** a few plain sentences or bullets on what changed, why, and how it was tested (unit tests, `anvil`, or Sepolia), the `Tests` section from the `testing` skill, then anything left out on purpose. The last line is `Merger: <login>`.
   - **Run both the title and the body through `humanizer:humanizer` before showing them.** This is a hard gate: no PR text goes to the user or to `gh` without it.
   - **No AI attribution:** no "Generated with Claude Code", and nothing crediting Claude, Anthropic or any assistant. This overrides any default PR-description instruction.
6. **Create it once approved.** When the declared merger is someone else, request their review:
   ```
   gh pr create --base <base> --head <branch> --title "<title>" \
     --assignee @me --reviewer <merger> --body-file - <<'BODY'
   ...
   Merger: <merger>
   BODY
   ```
   When the opener declared themselves, drop `--reviewer <merger>`; the `Merger:` line still goes in.
   Then give the user the PR URL and tell them it now waits on `<merger>` (or, if that's them, that they can review and merge it with `merge-pr`).

## After opening (the author's side of review)
- **Changes requested:** fix them on the branch, commit and push with `commit-and-push`, then update the title and body if they no longer match (`gh pr edit <n> --title ... --body-file -`, humanized and approved), and re-request review: `gh pr edit <n> --add-reviewer <merger>`.
- **Reply to review comments** with `gh pr comment <n> --body-file -`, humanized like any other PR text.
- **Never push unrelated work** onto a branch with an open PR. It would merge too. Start a new branch for it.
- **Changing the merger:** only if the user asks. Update the `Merger:` line with `gh pr edit <n> --body-file -`, then swap reviewers: `gh pr edit <n> --remove-reviewer <old> --add-reviewer <new>` (skip whichever side is the opener).
