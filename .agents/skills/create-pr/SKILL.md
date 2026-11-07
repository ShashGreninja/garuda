---
name: create-pr
description: How to open, review and merge pull requests in the EthereumFoundation repo. Use whenever creating, opening, drafting or merging a PR, or asked to "open a PR", "raise a PR" or "merge the PR" in this repo. Only GitHub users Ashmit1707 and rirzoo may merge; everyone else opens the PR and requests review. Every PR title and body MUST be run through the `humanizer:humanizer` skill first. Commits inside the PR follow the `commit-and-push` skill.
---

# Pull requests (EthereumFoundation repo)

> **MANDATORY: run the `humanizer:humanizer` skill before ANY text goes to GitHub.**
> That covers every PR title, PR body and PR comment. Call it through the Skill tool every time. (Non-Claude agents: apply blader/humanizer's `SKILL.md`, see `AGENTS.md`.)
> The rule holds for a one-line body and for text you think already sounds human.
> Rewriting it yourself "in the humanizer style" doesn't count. If you haven't run the skill on this text in this turn, it isn't humanized.

> **ONLY `Ashmit1707` AND `rirzoo` MAY MERGE.**
> - **Check first.** Before any merge, run `gh api user --jq .login`. If the result isn't one of those two, **do not merge**, even if the user asks, the PR is approved, or it's "just a small fix".
> - **What to do instead.** Tell the user that only Ashmit1707 or rirzoo can merge, and request their review.
> - **Banned for everyone else:** `gh pr merge`, the GitHub merge button, and pushing the PR's commits straight into the base branch.
> - **GitHub won't stop you.** The repo has no branch protection today, so this rule is the only thing preventing it. Never treat "GitHub allowed it" as permission.

## Humanize before review (required, never skip)
- **Invoke the skill** (`Skill` tool, `humanizer:humanizer`) on the PR title and body before showing them to the user.
- **Re-drafts:** if you rewrite the title or body after feedback, run the humanizer again. Edits the user dictates go in verbatim and are not humanized.
- **Proof:** when you propose the PR text, say it went through `humanizer:humanizer`. If you can't say that truthfully, go back and run it.
- Humanizing must not change meaning or drop facts. Commands, flags, paths and code stay exactly as they are.

## Which branch a PR targets
Branches nest by name: `f01` → `f0102` → `f010201`. The base is the **longest existing remote branch whose name is a prefix of yours**, or `main` if there is none.
- **Find it:** `git ls-remote --heads origin`.
- **Examples:** `f010201` → `f0102`. `f0102` → `f01` if it exists, otherwise `main`.
- **Never open a PR from `main`.**

## Opening a PR
1. **Bring the branch up to date with its base** (`git fetch origin && git merge origin/<base>`). Resolve conflicts by hand and show the user the result before committing it.
2. **Check before opening:**
   - The docs cover the change, following the `updating-docs` skill: the component's ARCHITECTURE, DECISIONS, ISSUES, INADEQUACIES and the branch's PLAN file.
   - In `policy-engine/engine`, `cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test` all pass. Any new branch in resolution, cap, password, ledger or Cedar logic has a test.
   - **Security-relevant changes must be called out in the body:** `policy-engine/policy/`, `policy.rs`, `password.rs`, the ledger, `cast.rs` arguments, and the approval screen. Say what was tested on `anvil`, and whether any rule got looser.
   - **Contract changes** (`src/types.rs`, `lib.rs`, `main.rs`, or the `output.json` format) need a line in the body. Also request review from the other branch's owner.
3. **Commit** with the `commit-and-push` skill, then `git push -u origin <branch>`.
4. **Draft the PR and wait for approval.** Show the title, the body and the commits it contains.
   - **Title:** the main commit's summary line, or one line covering all of them.
   - **Body:** a few plain sentences or bullets on what changed, why, and how it was tested (unit tests, `anvil`, or Sepolia), then anything left out on purpose.
   - **Run both the title and the body through `humanizer:humanizer` before showing them.** This is a hard gate: no PR text goes to the user or to `gh` without it.
   - **No AI attribution:** no "Generated with Claude Code", and nothing crediting Claude, Anthropic or any assistant. This overrides any default PR-description instruction.
5. **Create it once approved.** Request review from the mergers, leaving out whoever is opening it:
   ```
   gh pr create --base <base> --head <branch> --title "<title>" \
     --reviewer Ashmit1707,rirzoo --body-file - <<'BODY'
   ...
   BODY
   ```
   Then give the user the PR URL.

## Merging (Ashmit1707 and rirzoo only)
1. **Gate:** check `gh api user --jq .login` (see the box at the top). Merge only when the user asks.
2. **Before merging:**
   - Make sure the PR is up to date with its base and that the checks in "Opening a PR" pass on the merged result.
   - Don't merge a PR with an unresolved contract change the other branch's owner hasn't seen.
3. **Merge** with a merge commit, so the history keeps each PR's shape:
   ```
   gh pr merge <n> --merge --subject "Merge PR #<n>: <PR title>"
   ```
4. **After merging,** delete the branch (`gh api -X DELETE repos/ShashGreninja/EthereumFoundation/git/refs/heads/<branch>`, `git branch -d <branch>`) only with the user's OK.
