# Fixes applied (from `vulnerabilities.md`)

All verified: `uv run pytest` → 190 passed, 8 skipped (unchanged pass count). PoCs for each item re-run against patched code and confirmed blocked.

## C1 — stale document pick replayed forever
`pipeline/graph/build.py` `finish()`: clear `session.picks` / `session.candidates` whenever a task ends (`task is None`), not just `session.prepared`. A later task now must re-read and re-pick.

## C2 — unit grounded independently of amount (unit/number decoupling)
`pipeline/utilities/eth_transfer/handler.py`: added `conflicting_unit_near_value()` — flags when the grounded number sits next to a *different* unit word than the one chosen (e.g. "1000000 wei ... my eth wallet"). Wired into `validate()` as a new `Confirm("unit_mismatch", ...)` step before `prepare()`. Added matching question text to `questions.json`. Does not fire for the normal case (unit stated in a separate message/turn).

## C3 — grounding window never closes on chat turns
`pipeline/graph/build.py` `route()`: `chat` and `unclear` branches now pass `new_anchor=task is None`, so pasted/injected text in a pure chat turn (no pending task) stops being grounding evidence for the next task.

## H1 — mask token in document text → real address spliced onto approval screen
`pipeline/readers/document/reader.py` `_clean_name()`: strips any `<ADDR_n>/<WALLET_n>/<PAYEE_n>/<PII_n>/<CADDR_n>`-shaped token before the name is ever displayed, so untrusted text can no longer pose as something the vault later unmasks.

## H2 — unanchored substring grounding (address inside a hex blob; amount = any number)
`pipeline/readers/document/reader.py` `_validate()`: address grounding now requires a whole-token match via the boundary-anchored `ADDRESS` regex (was a bare substring test). Amount grounding now requires the number to sit immediately next to its own unit word (was `(?<![0-9.])...(?![0-9])` anywhere in the chunk, so invoice numbers/dates matched).

## H3 — documents bypass the secret scanner
`pipeline/graph/session.py` `add_document()`: runs `secrets.scan()` before loading, same as `ingest()`. A private key/seed phrase in an attached file is now rejected instead of reaching the (possibly cloud) reader.

## H4 — ENS/email boundary gap in "typed by the user" check
`pipeline/utilities/eth_transfer/handler.py` `_contains_phrase()`: boundary now also excludes `.`, `-`, `@` as valid right-hand neighbors, so `alice` inside `alice.eth`/`alice@x.com`/`bob-smith` is no longer "typed by the user."

## H5 — router can list the same utility multiple times in one turn
`pipeline/graph/build.py` `route()`: `utilities` list deduplicated with `dict.fromkeys()` before building task items.

## H6 — untrusted filename/source strings leak into replayed conversation memory
`pipeline/core/errors.py`: added `MEMORY_TEMPLATES` + `PipelineError.memory` property giving generic, filename-free text for `E_DOCUMENT`/`E_FLOW_BLOCKED`. `pipeline/graph/build.py` `fail()`: now stores `err.memory` (not `err.message`) as the checkpointed `AIMessage`, so the attacker-controlled filename never re-enters the router/planner prompt on a later turn. The user-facing reply is unchanged.

## H7 — reader manifests had no allowlist; any folder under `readers/` was imported and instantiated
`pipeline/core/registry.py` `Registry.load()`: only readers actually declared in an enabled utility's manifest (`readers: [...]`) are discovered/instantiated now; everything else under `pipeline/readers/` is ignored.

## Not changed (deferred)
- H8 (flow_policy self-attested `picked`) — structurally mitigated by C1 (stale picks can no longer exist across tasks), so the exploit path is closed; a full refactor (flow_policy independently checking `session.picks`) was left for a follow-up since it's a larger architecture change.
- M1–M10 and Low/hygiene items in `vulnerabilities.md` — not addressed in this pass; recommend a follow-up.
