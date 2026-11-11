# Plan: an engine CLI the pipeline can call

**Branch:** `f03_cli_test` (parent `f03`) · **Status:** engine side implemented (2026-11-11); the pipeline side is I36.

Background: [DECISIONS.md](DECISIONS.md) (D69, D70, D71) · [ARCHITECTURE.md](ARCHITECTURE.md) ("Pipeline queries and config proposals") · [../PIPELINE-OUTPUT.md](../PIPELINE-OUTPUT.md) (3.2, 8) · [INADEQUACIES.md](INADEQUACIES.md) (#39, #40)

## Goal

The pipeline can ask the engine questions (names, caps, spend history) and propose changes to payees and tags. It can't change policy itself, and the user no longer types the sudo password for every `pe` command.

## Answers (2026-11-11)

| Question | Answer |
|---|---|
| Can the pipeline change config directly? | **No.** It proposes a `config` request; the user approves it at `pe next` |
| How does the pipeline read engine data? | **`pe query`**, JSON on stdout |
| Time-limited grants? | **No.** A switch (`pe pipeline allow` / `deny`) that stays as set |
| Repeated sudo? | **No.** `NOPASSWD` for the one binary; the keystore and policy passwords protect the money |
| Analytics | **The model writes SQL** from `query schema`; the engine runs it sandboxed; rows go to the user, never back to the model |
| Cloud models | The pipeline warns before sending any prompt to a non-local backend |
| Transport | One shared module (`query.rs`). The CLI comes first, `engine.sock` messages can wrap it later |

## Tasks

| Task | Status |
|---|---|
| `query.rs`: `directory`, `caps`, `schema`, `sql` (authorizer, time limit, row cap) | Done |
| `pipeline allow` / `deny` / `status`, `pipelineReads` in the store | Done |
| `config` intent: `input/config.rs`, `config.rs`, `next` and `run` | Done |
| `payee add` (and saving a payee during a payment) needs the policy password | Done |
| Setup script: `NOPASSWD`, set the policy password first | Done |
| Pipeline side (I36) | Open, f01_pipeline |
| Tell the other branch owners about the shared files (I37) | Open |
| `engine.sock` messages for `query` (WinSol) | Not started |
