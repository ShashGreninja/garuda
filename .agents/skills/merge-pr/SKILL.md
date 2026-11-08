---
name: merge-pr
description: How to merge pull requests in the EthereumFoundation repo. Use whenever asked to "merge the PR", "merge X into Y", "land" a branch or "bring X to main". Only GitHub users Ashmit1707, rirzoo and Huzaimzaoraiz may merge; for anyone else, refuse and request their review. Before merging, the PR's title and body must describe what the branch holds now; a stale PR is redrafted through `create-pr` first.
---

# Merging pull requests (EthereumFoundation repo)

> **ONLY `Ashmit1707`, `rirzoo` AND `Huzaimzaoraiz` MAY MERGE.**
> - **Check first.** Run `gh api user --jq .login`. If the result isn't one of those three, **do not merge**, even if the user asks, the PR is approved, or it's "just a small fix".
> - **What to do instead.** Tell the user that only Ashmit1707, rirzoo or Huzaimzaoraiz can merge, and request their review (`gh pr edit <n> --add-reviewer Ashmit1707,rirzoo,Huzaimzaoraiz`).
> - **Banned for everyone else:** `gh pr merge`, the GitHub merge button, and pushing the PR's commits straight into the base branch.
> - **GitHub won't stop you.** The repo has no branch protection today, so this rule is the only thing preventing it. Never treat "GitHub allowed it" as permission.

> **Merge only when the user asks**, and only the PR they named. A merge into a shared branch can't be undone without rewriting history.

## 1. Find the head, the base and the PR
- **Head:** the branch the user named, or the current branch.
- **Base:** the one the user named; otherwise the nesting rule from `create-pr` (the nearest existing parent by code, or `main`).
- **PR:** `gh pr list --head <head> --base <base> --state open --json number,title,body,url`.

## 2. Make sure the PR text matches the branch (never skip)
The merge commit's subject is the PR title, and it lands on the base for good. A PR opened early often describes less than the branch holds now (PR #1 was merged with a stale title this way).
- **Compare** the PR's title and body with what's actually being merged:
  ```
  git fetch origin && git log --oneline origin/<base>..origin/<head>
  git diff --stat origin/<base>...origin/<head>
  ```
- **No PR:** open one with the `create-pr` skill (humanized, approved by the user), then come back here.
- **Stale PR:** redraft the title and body with the `create-pr` rules (humanized, approved), then apply them with `gh pr edit <n> --title "<title>" --body-file -`. GitHub allows only one open PR per head and base, so edit it rather than opening a second one.

## 3. Check the merged result
- **Mergeable:** `gh pr view <n> --json mergeable,mergeStateStatus,reviewDecision`. If it conflicts, or the head is behind its base, update the head branch first (`create-pr`, "Opening a PR", step 1). Never resolve conflicts in the merge itself.
- **Tests on the merged result**, when anything under `policy-engine/` changed:
  ```
  git switch --detach origin/<head> && git merge --no-edit origin/<base>
  cd policy-engine/engine && cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test
  git merge --abort 2>/dev/null; git switch -
  ```
  If anything fails, stop and report it. Don't merge "to fix it after".
- **Contract changes** (`src/types.rs`, `lib.rs`, `main.rs`, `output.json` format): the body must say so, and the other branch's owner must have seen it. If not, stop and ask.
- **Security-relevant changes** (`policy-engine/policy/`, `policy.rs`, `password.rs`, the ledger, `cast.rs` arguments, the approval screen): the body must say how they were tested and whether any rule got looser. A loosened Cedar rule needs the user's explicit OK.

## 4. Confirm, then merge
Show the user the PR number and URL, `<head> → <base>`, the final title, and the commit list from step 2. Once they confirm, merge with a merge commit so the history keeps each PR's shape:
```
gh pr merge <n> --merge --subject "Merge PR #<n>: <PR title>" --body "<PR title>"
```
- **No AI attribution** in the merge commit: the subject and body are exactly as above.
- **Never** squash, rebase, or use `--admin` to bypass anything.
- If the merge fails, stop and report the exact error.

## 5. After merging
- **Sync the local base:** `git switch <base> && git pull --ff-only`.
- **Delete the head branch** only with the user's OK: `gh api -X DELETE repos/ShashGreninja/EthereumFoundation/git/refs/heads/<head>` and `git branch -d <head>`. Never delete a branch that still has open child PRs or children of its own (`git ls-remote --heads origin`).
- **Children:** list the open branches nested under `<base>` (`gh pr list --base <base>`), and tell the user they are now behind and should merge `<base>` in before their own merge.
- **Promoting further up:** if the user wants the change to reach the base's parent too (`f0102` → `f01_pay` → `main`), that is a new PR per hop, each starting again at step 1.
