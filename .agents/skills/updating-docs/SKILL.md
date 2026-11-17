---
name: updating-docs
description: How to update the EthereumFoundation docs and READMEs. There are doc sets docs/policy-engine/, docs/pipeline/ and docs/extension/ (the extension's also has EXTENSION.md and its reports), each with ARCHITECTURE, DECISIONS, ISSUES, INADEQUACIES and per-branch PLAN files. Use whenever a change needs documenting, a decision is made, an issue opens or closes, a limit is found or fixed, or a README changes. README prose MUST go through the `humanizer:humanizer` skill first; files under docs/ are not humanized.
---

# Updating docs (EthereumFoundation repo)

> **Humanize READMEs only.** Prose written into `README.md` or `policy-engine/README.md` (or any other README) MUST go through the `humanizer:humanizer` skill before it lands. Call it through the Skill tool every time. (Non-Claude agents: apply blader/humanizer's `SKILL.md`, see `AGENTS.md`.)
> Rewriting it yourself "in the humanizer style" doesn't count. If you haven't run the skill on this text in this turn, it isn't humanized.
>
> **Never humanize anything under `docs/`.** ARCHITECTURE, DECISIONS, ISSUES, INADEQUACIES and PLAN files are team reference: write them plainly and keep their structured style (tables, bold-label bullets). Don't run them through the humanizer or restyle existing entries.

## Using the humanizer (READMEs)
1. **Load it first.** Call `humanizer:humanizer` before writing any README text, so its rules are in front of you.
2. **Run it on the draft.** Use **file mode**: it rewrites prose only and leaves code blocks, inline code, commands, paths, addresses, numbers and link targets untouched.
3. **Give it the voice.** Pass a paragraph of the surrounding README as the writing sample: short, plain and direct, with tables where they help.
4. **Check it.** The rewrite must not add, drop or change any fact, command, chain ID, amount, version, date or decision number. A lost or invented fact is a bug: fix it before going on.
5. **Re-run on re-drafts.** Text the user dictates goes in verbatim and is not humanized.
6. **Say so.** When you show the text, say it went through `humanizer:humanizer`.

Humanize only what you changed, and only once, when you write it. Never rewrite untouched paragraphs.

**Never humanize instructions to models or agents:** `AGENTS.md`, `CLAUDE.md`, `.agents/**`, `.cedar` files and the pipeline's prompts. Their wording is behaviour.

## The doc sets
Each component has its own folder with the same files:

| Folder | Covers | Code it documents |
|---|---|---|
| `docs/policy-engine/` | Engine, policy, cast, approval screen | `policy-engine/**` |
| `docs/pipeline/` | Natural-language request → `output.json` | Pipeline code (path set by its first PR) |

**The extension** (`extension/`, `policy-engine/bridge/src/bin/wallet-host.rs`) has its own folder, `docs/extension/` (D131): `ARCHITECTURE.md`, `DECISIONS.md`, `ISSUES.md` and `INADEQUACIES.md` follow the rules in "What goes where" below, plus:
- `EXTENSION.md` is kept current: in the same commit as an extension change, update its feature row, error row (`E<n>`, never deleted; a fix changes the status), limits and decisions index.
- Decision and inadequacy numbers are shared with `docs/policy-engine/`: a new entry, in either folder, takes one more than the highest in both files.
- Test runs and reviews go in `docs/extension/` (`TEST-REPORT.md`, `RED-TEAM.md`, or a new report file listed in `EXTENSION.md`). Issues are numbered in this folder (I1 on); an open error gets an `ISSUES.md` row when it needs an owner. There is no PLAN file yet.

- **Pick the folder** by the paths the change touches. A change touching both components updates both folders.
- **`docs/pipeline/` doesn't exist yet.** Create it with the pipeline's first documented change, using the same file set. Don't create empty placeholders before then.
- **The `output.json` contract lives in one place:** `docs/PIPELINE-OUTPUT.md` (shared by both components; not under either folder). Every other doc links to it rather than copying it. A contract change updates that file (including its intent registry), adds a DECISIONS entry in **both** folders and opens an ISSUES row in the other folder for the follow-up.

## What goes where (each folder)

| File | Update when | How |
|---|---|---|
| `ARCHITECTURE.md` | A module, flow, type, file layout, network or RPC detail changes | Edit in place, so it always describes the current state. Keep the module and owner table true. |
| `DECISIONS.md` | A choice is made between alternatives, or a decision is reversed | **Append-only.** Add `### D<n>. <title> (<YYYY-MM-DD>)` with the choice and the reason. Never rewrite old entries. A reversal is a new entry saying "Supersedes D<k>". |
| `ISSUES.md` | Something open needs an owner or a decision | Add a row with the next `I<n>` and an owner. To close one, set the status to `Resolved in <commit hash>` (fill the hash in after the commit lands). Never delete rows. |
| `INADEQUACIES.md` | A limit is found that the system doesn't or can't handle yet, or one is fixed | Add it with what would fix it. When it's fixed, remove it and add a DECISIONS entry saying how. |
| `PLAN-<branch>.md` | Scope, tasks or interfaces of that branch change | Only the branch's owner edits their own plan. If the change affects the other plan, tell the user so the other owner can be told. |

Security limits belong in INADEQUACIES, not hidden in ISSUES. Write them honestly: say what is *not* protected.

## READMEs

| File | Audience | Update when |
|---|---|---|
| `README.md` (root) | Anyone landing on the repo | The project's scope, components or top-level setup change |
| `policy-engine/README.md` | Someone running the engine | Install steps, CLI commands or flags, network or RPC setup, or keystore and faucet steps change |

Each CLI command or flag change updates its usage line. Keep commands copy-pasteable and tested.

## Order of work
1. Write the `docs/` changes directly. For README changes, load the humanizer, draft, humanize, then write.
2. Show the user the doc diff with the code change.
3. Commit the docs in the same commit as the change they describe, using `commit-and-push`. Then fill in any `<commit hash>` placeholders in a follow-up commit.
Releases and versioning aren't set up for this project. If the user asks for a release, add a section here first and agree on it with them.
