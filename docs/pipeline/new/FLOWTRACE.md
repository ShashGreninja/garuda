# Flowtrace: what each part sent the next

A dev-mode tool. It records, in a real run, every message that crosses a boundary of the system. Decision: pipeline D61.

## Use

```sh
FLOWTRACE=1 policy-engine/scripts/demo.sh        # or any dev-mode wallet start; use the app as usual
uv run python -m pipeline.devtools.flowtrace --open      # HTML report of the latest run
uv run python -m pipeline.devtools.flowtrace --follow    # live, in a second terminal
uv run python -m pipeline.devtools.flowtrace --term      # in the terminal
uv run python -m pipeline.devtools.flowtrace list        # all runs; `-n 2` is the run before the latest
```

The wallet prints `Flowtrace is on: <file>` when it starts. Traces are in `$XDG_STATE_HOME/ethereum-wallet/flowtrace/` (default `~/.local/state/ethereum-wallet/flowtrace/`), folder `0700`, files `0600`. They hold real addresses, amounts and document text: keep them local. Passwords never appear.

Dev mode only. The setgid wallet ignores `FLOWTRACE`, and the pipeline installs its hooks only when the wallet's `hello` says `dev`.

## What is recorded

| Stage | Written by | What |
|---|---|---|
| Wallet ⇄ pipeline (`wire`) | wallet | every JSON line on the pipe, both ways (a `turn`'s text is left to ingest) |
| Wallet ⇄ engine (`engine`) | wallet | every line on `engine.sock`, both ways; a password answer is noted, not logged |
| You (`user`) | wallet | what the wallet showed you |
| Ingest | pipeline | what you typed (after the secret scan), the masked text, the address vault |
| Engine context | pipeline | the context built from the engine's `ready` and queries |
| P-LLM | pipeline | system prompt, conversation, raw reply, script, schemas |
| Interpreter | pipeline and interpreter child | the job crossing to the child, each line it runs and the variables after it, each tool call |
| Document | pipeline | attach, the reader child's job and result |
| Q-LLM | interpreter child | the chunk it sees, its reply, each record accepted or dropped |
| Intent calls | interpreter child | each queued request with where every value came from |
| Release gate | pipeline | what it received and the final payloads |
| Wallet questions (`ui`) | pipeline | `say`, `show`, `confirm`, `choose`, `fallback` |

## Add logging for new code

Pick the smallest that fits (`pipeline/devtools/flowtrace/registry.py`):

```python
from pipeline.devtools.flowtrace import trace, point, watch, watch_all

@trace("gate", "Cap check")                 # in the source: arguments, result, seconds, error
def cap_check(amount): ...

point("gate", "Chosen route", {"route": r}) # a value inside a function

watch("pipeline.x.y:Class.method", "qllm") # no edit to the code (put it in pipeline/devtools/flowtrace/hooks/)
watch_all("pipeline.interpreter.runtime:Interpreter", "interpret", prefix="_tool_")
```

- All of these do nothing while `FLOWTRACE` is unset.
- A new stage is one line in `STAGES` (`flowtrace/core.py`) and a colour in `view.py`.
- A new intent or interpreter tool needs nothing: `Interpreter._emit` and `_tool_*` are already hooked.
- Hooks run in a role: `PIPELINE` (the wallet's child) or `INTERPRETER` (the interpreter child, which also runs the Q-LLM). Pass `roles=` for code that runs in the interpreter child.
- `pipeline/tests/devtools` fails when a hook's target has been moved or renamed: fix the hook in the same change.
- Anything logged goes through `plain()` (`plain.py`): keys that look like secrets are masked, base64 is cut. Never write a password or the raw `turn` text by hand.

## How it works

The pipeline's stdout is the protocol, so the pipeline writes `FT <json>` lines on stderr. The wallet reads that pipe, keeps the `FT ` lines in the trace file with its own events, and the rest in `pipeline.log`. Run outside the wallet (standalone or in tests), `FLOWTRACE_FILE=<path>` sends the events to that file instead of stderr. The interpreter child is started with `FLOWTRACE_CHILD_FILE` (a temp file in the session dir); the parent reads it back after the run and writes the events into its own stream, so one file shows the whole turn in time order. Landlock and the environment clearing are unchanged except that the wallet passes `FLOWTRACE=1`.

## Limits
- A turn's text is logged only if it passed the secret scan; a rejected turn shows as rejected.
- Events from the wallet and the pipeline are ordered by wall-clock time; they share a machine, so this is exact enough to read a turn.
- It records what the system does, not the screen: the wallet's TUI is shown through `user` events (what was said to you), not drawn.
