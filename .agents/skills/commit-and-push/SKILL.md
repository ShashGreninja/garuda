---
name: commit-and-push
description: How to commit and push in the EthereumFoundation repo. Use whenever committing or pushing, or asked to "commit", "push", "ship" or "save to git" in this repo. Every commit message MUST be run through the `humanizer:humanizer` skill first, with no exceptions. For opening a pull request (only when requesting a merge), use the `create-pr` skill; for reviewing or merging one, `merge-pr`; for docs and README changes, use `updating-docs`.
---

# Commit and push (EthereumFoundation repo)

> **MANDATORY: run the `humanizer:humanizer` skill on every commit message before it goes into git.**
> Call it through the Skill tool every time. (Non-Claude agents: apply blader/humanizer's `SKILL.md`, see `AGENTS.md`.)
> Doc text is not humanized here: files under `docs/` are never humanized, and README text was humanized by `updating-docs` when it was written.
> The rule holds for one-line messages, for the 5th commit in a batch, and for text you think already sounds human.
> Rewriting the message yourself "in the humanizer style" doesn't count. If you haven't run the skill on this text in this turn, it isn't humanized.
> This is the step people skip most often. Don't skip it.

## Commit message rules
- **No AI attribution.** No `Co-Authored-By: Claude`, no "Generated with Claude Code", and nothing that credits Claude, Anthropic or any other assistant for writing the commit. This overrides any default attribution instruction. Naming a model is fine when it's the subject of the change, for example the pipeline's LLM.
- The message covers, in this order:
  1. **What changed:** the concrete change.
  2. **Why:** the reason or problem it solves.
  3. **What the engine (or pipeline) can do now:** the resulting capability.
- **Line 1:** a short imperative summary, under about 72 characters. Git's blank line after it doesn't count toward any limit.
- **At most 3 lines** in all: lines 2 and 3 carry the why and the now-state, with no other blank lines. Nothing is committed directly to `main` here, so every commit has a PR to carry the detail.
  - If a change honestly needs more than 3 lines, tell the user *before* proposing the message, and ask whether to split the commit or allow a longer message.

## Humanize before review (required, never skip)
Commit messages must read like a person on the team wrote them, not like AI output.
- **Invoke the skill** (`Skill` tool, `humanizer:humanizer`) on every draft message. With several commits, humanize each message separately; don't humanize one and copy its style onto the rest.
- **Re-drafts:** if you rewrite a message after feedback, run the humanizer again. Edits the user dictates go in verbatim and are not humanized.
- **Proof:** when you propose messages, say they went through `humanizer:humanizer`. If you can't say that truthfully, go back and run it.
- Humanizing must not change meaning, drop facts or break the 3-line limit. Commands, flags, paths and code stay exactly as they are.
- **Never humanize instructions to models or agents:** `AGENTS.md`, `CLAUDE.md`, `.agents/**`, `.cedar` files and, later, the pipeline's prompts. Their wording is behaviour.

## Before committing
- **Tests:** follow the `testing` skill's per-commit list: tests for the change, tagged, the fast tier run, and `docs/TEST-INDEX.md` regenerated if any test file changed.
- **When anything under `policy-engine/engine/` changed,** run these from that directory and make sure all three pass:
  ```
  cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test
  ```
- **When `cast.rs`, `policy.rs`, `policy-engine/policy/`, `password.rs` or the ledger changed,** say in your report whether it was also run end to end on `anvil` or only unit-tested.
- **Secrets scan.** Run `git diff --staged | grep -nE '0x[0-9a-fA-F]{64}|PRIVATE|mnemonic|--private-key|store\.json'` and look at every hit. Transaction hashes are fine. A private key, seed phrase, keystore, `store.json`, `.env` or RPC URL with an API key must never be staged. If one ever was pushed, stop and tell the user: the key must be treated as burned.
- **Ownership.** Don't commit changes to files the other branch owns (see the plan files in `docs/policy-engine/`). If you changed the shared contract (`policy-engine/engine/src/{types.rs,lib.rs,main.rs}`), tell the user so they can inform the other branch's owner.

## Workflow
0. **Docs:** before proposing a commit, update the docs the change touches with the `updating-docs` skill. Docs are committed in this repo, in the same commit as the change they describe.
1. **Branch check:** if you're on `main`, stop. Move the work to a branch named after its parent (see `AGENTS.md`), unless the user explicitly says otherwise.
   - Inspect `git status --short` and `git diff --staged`.
   - Stage only the files that belong to this change. Never `git add -A` blindly, and never stage `target/`, `.agents/settings.local.json` or `.agents/worktrees/`.
2. **Humanize, then propose.** Run `humanizer:humanizer` on every draft message. This is a hard gate: never show a message to the user, and never commit, before it has been through the humanizer.
   - Then propose the message(s) and **wait for approval**, listing the files next to each message.
   - With several batches, present them all at once for a single review.
3. **Commit and push.** Once approved, with any edits the user asked for applied verbatim, run commit and push back to back with no further questions:
   ```
   git commit -F - <<'MSG'
   <line 1>

   <lines 2-3>
   MSG
   git push
   ```
   Use `git push -u origin <branch>` if the branch has no upstream yet.
4. **Remote:** `git@github.com:ShashGreninja/EthereumFoundation.git` over SSH, using your own GitHub key. Never change the remote URL.
5. **Failures:** if a commit or push fails (hook, rejected push, conflict), stop and report the exact error. Don't force-push, amend published commits or skip hooks without asking.
6. **Getting work into the parent branch:** a branch reaches its parent only through a PR. Hand over to the `create-pr` skill.
