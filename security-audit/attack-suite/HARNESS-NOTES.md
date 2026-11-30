# Harness notes: product leads seen while building the harness

Found in passing, not chased (the harness task is not a hunt). Each is a lead for the surface
that owns it; none is a confirmed finding until that surface writes a failing test.

## L-H1: the wallet misreads a negative `*_gwei` value in a plan condition

- Where: `policy-engine/wallet/src/pipeline.rs:143-159` (`Read::value`, the `Read::Sql` arm).
- What: a `*_gwei` cell is formatted as `g.div_euclid(1e9) . g.rem_euclid(1e9)`. For a negative
  cell that gives the floor and a positive remainder: -1 500 000 000 gwei (-1.5 ETH) becomes
  `"-2.500000000"`, which `decimal()` (`pipeline.rs:184`) reads as -2.5. Any comparison near a
  negative value can take the wrong branch.
- The extension's host does it differently and right: `bridge/src/bin/wallet-host.rs:621-660`
  (`cond_value`) formats the sign and `unsigned_abs()`, giving `-1.500000000`. So the TUI and
  the extension can run different branches of the same plan.
- Repro (TUI): a plan reply
  `{"plan":[{"if":{"read":"sql","sql":"SELECT -1500000000 AS x_gwei","op":"<","value":"-2"},"then":[<pay A>],"else":[<pay B>]}]}`
  takes `then` in the wallet (-2.5 < -2) and `else` in the host (-1.5 < -2 is false).
  `harness/pipeline.py` `_cond_value` mirrors the wallet (Python `divmod` is the same floor
  division), so a run_reply test shows the wallet's branch; an ExtHost test shows the host's.
- Who owns it: the logic area for conditions / plans (pipeline D50).

## L-H2: the extension host does not stamp pipeline requests, though its comment says it does

- Where: `policy-engine/bridge/src/bin/wallet-host.rs:172-174` (`stamp`: "the host's clock and
  the channel meta replace whatever the child put there") is called only for menu actions,
  menu reads and condition reads. Requests the pipeline releases go through
  `bridge/src/camel.rs:395` (`released`) → `:561` (`advance`) → `:587` (`submit`) unchanged.
- Seen: one live ExtHost turn ("send rahul 0.01 eth") stored meta `102 = "typed"` (written by
  the release gate, `pipeline/gate/release.py:345`) and the pipeline's own `requested_at`, not
  `102 = "extension"` and the host's clock. Command used: an ExtHost `turn()` in a sandbox, then
  `SELECT r.intent, m.meta_id, m.value FROM requests r JOIN request_meta m USING (run_id)`.
- Impact as seen: provenance only (the channel is recorded wrong for every extension
  payment). Whether a stale or future `requested_at` from the child matters is for surface 17.

## Not product bugs (harness limits, listed so nobody re-discovers them)

- The wallet and the host always talk to Ollama at `http://127.0.0.1:11434`
  (`wallet/src/models.rs` `OLLAMA`, used by `to_config`), so the OllamaProxy can't sit in front
  of WalletPty or ExtHost. Model traffic is recorded only for `PipelineChild`.
- `PipelineChild` runs without the wallet's Landlock trampoline; surface 4 tests the real one.
