# Status of the audit findings (2026-12-01, branch `MVP-security`)

The audit in this folder ran on `1933a46f`. The security review of MVP `230683f9` (2026-12-01) re-checked it, added the external-agent path, and ranked 22 issues. This file says what happened to each. Decision numbers are the policy engine's (`docs/policy-engine/DECISIONS.md`) unless marked "pipeline".

| Review id | Pentest ids | What | Status | Where |
|---|---|---|---|---|
| H1 | (new), INADEQUACIES 35 | An injected agent writes the "user's words" for its own plan | Fixed in part: the wallet marks agent requests itself, every prompt of an agent plan says it came from the agent with its claimed words, and unsaved addresses and schedules need the policy password. Open: a named `origin` field in the engine card, a Cedar rule with lower caps for agents (I49, pipeline I57) | D165 |
| H2 | F-SIGN-1 | A replaced `cast` changes what is signed behind a correct card | Fixed: the daemon builds each type 2 transaction itself and refuses `cast mktx` output that differs | D164 |
| H3 | B-L1-1, DR-LLM-3, B-L11-3 | Units, negation and unnamed actions passed the gate silently | Fixed: unit-aware amounts, a confirm line for a payee the user ruled out, a confirm line for an action the user didn't name | pipeline D84 |
| H4 | DR-INT-1 | A document's record count chose an `if` branch | Fixed: document lists stay untrusted even when empty; `len()` keeps their trust | pipeline D84 |
| M1 | DR-SBX-1, DR-SBX-3 | The pipeline child could reach `engine.sock` in dev mode | Fixed: seccomp refuses `AF_UNIX` sockets in the child. Open: Chromium runs with its own sandbox off inside the child's | D166 |
| M2 | DR-SBX-2 | Setgid mode accepted a partly enforced Landlock | Fixed: ABI 4 or later required | D166 |
| M3 | INADEQUACIES 78 | The team's hosted indexer was the default | Fixed: off unless the user chooses an indexer | D168 |
| M4 | DR-LOG-1, -2, -3 | Model key, keyed RPC URLs and tracebacks in logs | Fixed | pipeline D84 |
| M5 | B-L11-2, B-L11-1, B-L4-1 | Wrong schedule, invoice on the wrong payment, resume card | Fixed: schedule grounding and `Nd`/`Nm`, attachments by request index. B-L4-1: the card now states what is skipped; the contract change stays open | pipeline D84, D172 |
| M6 | DR-STDIO-3, B-L13-1, DR-HOST-1 | The child wrote the request's time and prompt | Fixed in both front ends | D169 |
| M7 | DR-PRIV-1 | ENS names and tags reached remote models | Fixed for ENS names and tags. Open: unsaved people's names and document text (use a local Q-LLM) | pipeline D84 |
| M8 | DR-SUP-1, DR-SUP-2 | Root installer ran the user's `uv` and dropped hashes | Fixed: root-owned `uv` only, `--require-hashes`, binary hashes shown and confirmed | D173 |
| M9 | DR-ENG-1 | Password backoff failed open | Fixed: fails closed | D167 |
| L1 | (new) | Pairing prompts could lock the user's agent out | Fixed: `/agent on` ends the quiet period | D170 |
| L2 | (new) | An agent could probe saved payee names | Fixed: name codes reach agents as `refused` | D170 |
| L3 | DR-EXT-1, DR-EXT-2 | Extension stored keyed URLs and raw read results | Fixed | D174 |
| L4 | DR-EXT-3 | "Nothing was sent" after a drop | Fixed | D174 |
| L5 | DR-TUI-1 | A paste ran as a local command | Fixed | D171 |
| L6 | DR-INT-2 | No memory limit in the interpreter child | Fixed: 2 GiB address space, 120 s CPU | pipeline D84 |
| L7 | (new) | Agent socket fallback in the shared temp directory | Fixed: home directory first | D170 |
| L8 | DR-SUP-3 | Local model chosen by tag only | Fixed as an option: `local.digest` pin | pipeline D85 |
| L9 | (new) | No sandbox on a kernel without Landlock | Fixed: dev mode refuses unless `WALLET_ALLOW_UNSANDBOXED=1` | D166 |

The other findings in `bugs/`, `review/` and `findings/` were not part of this round and remain as reported.
