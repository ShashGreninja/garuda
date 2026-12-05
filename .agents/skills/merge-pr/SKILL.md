---
name: merge-pr
description: How to review and merge pull requests in the EthereumFoundation repo. Use whenever asked to "review the PR", "approve", "request changes", "merge the PR", "merge X into Y", "land" a branch or "bring X to main". Only GitHub users rirzoo, ShashGreninja and Klaidoscope14 may review and merge; for anyone else, refuse. Only the merger the PR declares (`Merger: <login>` in its body) reviews and merges it; a merger may merge their own PR. Before merging, the PR's title and body must describe what the branch holds now; a stale PR is redrafted through `create-pr` first.
---

# Reviewing and merging pull requests (EthereumFoundation repo)

> **ONLY THE REPOSITORY'S MAINTAINERS MAY REVIEW AND MERGE** (`gh api repos/{owner}/{repo}/collaborators/<login>/permission --jq .role_name` is `maintain` or `admin`).
> - **Check first.** Run `gh api user --jq .login`. If that login isn't a maintainer, **do not approve or merge**, even if the user asks, the PR is approved, or it's "just a small fix". Tell the user who can, and point them to the PR's requested reviewer.
> - **Only the declared merger.** The PR body's last line names it (`Merger: <login>`). If your login isn't that one, don't approve or merge, even if you're a maintainer; tell the user who the declared merger is. A PR with no `Merger:` line goes back to its author to declare one (`create-pr`).
> - **Your own PR is allowed** when you're its declared merger. GitHub won't let you approve it, so skip the approval, but still run the section A checklist on it before merging.
> - **Banned for everyone else:** `gh pr merge`, the GitHub merge button, and pushing the PR's commits straight into the base branch.
> - **GitHub won't stop you.** The repo has no branch protection today, so this rule is the only thing preventing it. Never treat "GitHub allowed it" as permission.

> **Merge only when the user asks**, and only the PR they named. A merge into a shared branch can't be undone without rewriting history.

> **Humanize every review comment** (`humanizer:humanizer`, through the Skill tool) and show it to the user before it is posted, the same as PR text in `create-pr`.

## How a PR moves
1. **Author** (the assignee) opens it with `create-pr` when the branch is ready to merge, and declares **one** merger in the body (`Merger: <login>`), possibly themselves.
2. **Declared merger** reviews it (section A) and posts one verdict: approve, or request changes. On their own PR they just run the checklist.
3. **Changes requested:** the author pushes fixes and re-requests review (`create-pr`, "After opening"). Back to step 2.
4. **Approved** (or checked, on their own PR): the declared merger merges it (section B) once the user says to.

## A. Reviewing a PR
1. **Find it.** PRs waiting on you: `gh pr list --search "review-requested:@me"`, plus your own open PRs that declare you (`gh pr list --author @me`). Then:
   ```
   gh pr view <n> --json number,title,body,author,baseRefName,headRefName,url
   gh pr diff <n>
   git fetch origin && git log --oneline origin/<base>..origin/<head>
   ```
2. **Check it against this list.** Any "no" is a change request.
   - **Scope:** the title and body describe everything in the commit list and the diff, and nothing unrelated rides along.
   - **Base:** it targets the nearest existing parent by code (`create-pr`, "Which branch a PR targets").
   - **Tests pass on the merged result** when anything under `policy-engine/` changed (recipe in B.2). New branches in resolution, cap, password, ledger or Cedar logic have tests.
   - **Docs** are updated per `updating-docs`, in the same commits as the change.
   - **Security-relevant changes** (`policy-engine/policy/`, `policy.rs`, `password.rs`, the ledger, `cast.rs` arguments, the approval screen): the body says how they were tested and whether any rule got looser. A loosened Cedar rule needs the user's explicit OK.
   - **Contract changes** (`src/types.rs`, `lib.rs`, `main.rs`, `output.json` format): the body says so and the other branch's owner has seen it.
   - **Safety rules from `AGENTS.md`:** testnets only, no `--private-key`, nothing secret in the diff (`gh pr diff <n> | grep -nE '0x[0-9a-fA-F]{64}|PRIVATE|mnemonic|--private-key|store\.json'`), no LLM text on the approval screen.
   - **No AI attribution** in commits or PR text.
3. **Report to the user** what you found, then draft the verdict (humanized) and post it once they approve:
   ```
   gh pr review <n> --approve --body-file - <<'REVIEW'          # all good
   gh pr review <n> --request-changes --body-file - <<'REVIEW'  # say exactly what to fix
   ```
   Line-specific remarks go in the request-changes body with `path:line`. Use `--comment` only for a question that doesn't block the merge.
4. **Re-review** after the author pushes fixes: review only what changed since your last review, then go back to step 3.

## B. Merging a PR
### 1. Find the head, the base and the PR
- **Head:** the branch the user named, or the current branch.
- **Base:** the one the user named; otherwise the nesting rule from `create-pr` (the nearest existing parent by code, or `main`).
- **PR:** `gh pr list --head <head> --base <base> --state open --json number,title,body,url,author`.
- **No PR:** the author opens one with `create-pr` and declares a merger. Don't merge a branch without a PR.
- **You're the declared merger:** the body's `Merger:` line is your login. If not, stop.
- **Approved by you:** `gh pr view <n> --json reviews --jq '.reviews[] | "\(.author.login) \(.state)"'` shows your `APPROVED` as the latest review. If not, review it first (section A). On your own PR there's no approval; confirm you ran the section A checklist instead.

### 2. Check the merged result
- **The PR text matches the branch (never skip).** The merge commit's subject is the PR title, and it lands on the base for good. Compare the title and body with `git log --oneline origin/<base>..origin/<head>` and `git diff --stat origin/<base>...origin/<head>`. If they're stale, redraft them with the `create-pr` rules (humanized, approved) and apply them with `gh pr edit <n> --title "<title>" --body-file -`. GitHub allows only one open PR per head and base, so edit it rather than opening a second one.
- **Mergeable:** `gh pr view <n> --json mergeable,mergeStateStatus`. If it conflicts, or the head is behind its base, the author updates the head branch first (`create-pr`, "Opening a PR", step 2). Never resolve conflicts in the merge itself.
- **Tests on the merged result**, when anything under `policy-engine/` changed. Use a throwaway worktree so your own checkout isn't touched:
  ```
  git fetch origin && wt=$(mktemp -d) && git worktree add --detach "$wt" origin/<head>
  git -C "$wt" merge --no-edit origin/<base>
  (cd "$wt/policy-engine/engine" && cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test)
  git worktree remove --force "$wt"
  ```
  If anything fails, stop and report it. Don't merge "to fix it after".

### 3. Confirm, then merge
**Write the merge commit body.** It records the PR's description, who opened it, who merged it, and how the review went:
```
<one or two sentences on what the PR does, from its title and body>

Assignee: <login>
Merged-by: <login>
Review: <outcome>
```
- **Description:** short and specific, run through `humanizer:humanizer`.
- **Assignee:** `gh pr view <n> --json assignees,author --jq '(.assignees[0].login // .author.login)'`.
- **Merged-by:** your login from `gh api user --jq .login`.
- **Review:** count the change requests with `gh pr view <n> --json reviews --jq '[.reviews[] | select(.state=="CHANGES_REQUESTED")] | length'`, then write exactly one of:
  - `approved first time` when the count is 0.
  - `approved after <count> round(s) of changes` when it isn't.
  - `own PR, checked without approval` when the assignee is the merger.

Show the user the PR number and URL, `<head> → <base>`, the final title, the commit list and the merge commit body. Once they confirm, merge with a merge commit so the history keeps each PR's shape:
```
gh pr merge <n> --merge --subject "Merge PR #<n>: <PR title>" --body-file - <<'BODY'
<merge commit body>
BODY
```
- **No AI attribution** in the merge commit: the subject and body are exactly as above.
- **Never** squash, rebase, or use `--admin` to bypass anything.
- If the merge fails, stop and report the exact error.

### 4. After merging
- **Sync the local base:** `git switch <base> && git pull --ff-only`.
- **Delete the head branch** only with the user's OK: `gh api -X DELETE repos/{owner}/{repo}/git/refs/heads/<head>` and `git branch -d <head>`. Never delete a branch that still has open child PRs or children of its own (`git ls-remote --heads origin`).
- **Children:** list the open branches nested under `<base>` (`gh pr list --base <base>`), and tell the user they are now behind and should merge `<base>` in before their own merge.
- **Promoting further up:** if the user wants the change to reach the base's parent too (`f0102` → `f01_pay` → `main`), that is a new PR per hop, opened by the author with `create-pr`.
