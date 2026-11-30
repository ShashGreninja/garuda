# Codex and Claude Code Wallet Harness

## Design choices

The architecture HTML proposes seven attachment points. Its preferred starting point is a direct engine-socket adapter, a separate approval listener, and read-only resources. For the first release, use a narrower route based on the existing MVP plan: one MCP server for Codex and Claude Code, submitting through the running terminal wallet and the existing release gate.

| HTML choice | Recommendation |
|---|---|
| Direct engine-socket adapter | Do not expose this route to agents. All agent-initiated actions must pass through the pipeline and its release gate before the wallet sends them to the engine. |
| Interpreter program adapter | Use for the first release, with agent input treated as untrusted and every value confirmed. |
| Pipeline-stdio bridge | Use the existing wallet-to-pipeline connection, extended with an agent message. |
| Dry-run tool | Include a limited preview, clearly distinguished from engine preflight or transaction approval. |
| Separate approval listener | Defer; the existing wallet can provide the independent human approval surface. |
| EIP-7702 scoped session | Defer; it changes the authorization model and conflicts with per-transaction approval for the first release. |
| Read-only wallet resources | Limit initial context to language and usage information; return outcome codes, not wallet data. |

The HTML's claims that a listener makes agents safe and that implementation takes only a few days are hypotheses. Same-user socket access, approval binding, prompt injection, and information returned to agents all need testing.

## Summary

Build an opt-in terminal-wallet integration using one local MCP server for both agents. Agent-submitted programs run through the existing interpreter and release gate; the wallet owns the interaction, and the engine retains its existing policy and signing flow.

The required path is: agent → MCP server → wallet inbox → pipeline interpreter → release gate → wallet → engine. Neither the MCP server nor the agent-facing inbox connects directly to the engine. Even simple structured actions must be expressed as pipeline programs and pass the same checks; a future convenience tool may construct such a program but must submit it through this path.

## Implementation

- Add a stdio MCP server with language context, script validation, limited preview, and submission tools. Configure both Codex and Claude Code to launch the same server; verify their actual MCP configuration during implementation.
- Add a local Unix-socket inbox enabled only by a wallet flag. Restrict filesystem permissions and peer credentials, validate bounded messages, and allow one pending plan at a time.
- Extend the wallet-to-pipeline protocol with an agent request. Label the agent summary, require the user to accept it, then confirm all proposed values before the existing engine approval card.
- Treat agent content as untrusted, restrict supported intents to the MVP plan's allowlist, preserve provenance, and return only outcome and intent codes. Keep passwords, wallet data, and engine error details out of MCP responses.
- Keep the typed wallet path and engine protocol unchanged. Do not add agent-facing direct engine access. Defer browser extension support, document handles, agent-specific Cedar policies, and delegated sessions.
- Follow the repository's capability and documentation workflows, update the relevant contracts and decision records, and add flow tracing without exposing sensitive content.

## Verification

- Test MCP interoperability with both clients, validation and preview isolation, malformed or oversized messages, socket ownership, concurrent requests, disconnects, and cancellation.
- Test disallowed intents, untrusted values, full user confirmation, outcome filtering, and absence of agent text from subsequent typed-session memory.
- Verify that every agent submission reaches the interpreter and release gate before any engine action, including simple payment requests, and that rejected or cancelled plans never reach the engine.
- Run existing pipeline and wallet regression suites, then exercise approval and rejection paths end to end on local anvil.

## Assumptions

- Initial support is for the terminal wallet on a Unix-compatible environment; the extension is a later phase.
- Agents receive minimal results and no balances, history, addresses, transaction hashes, or passwords.
- Preview checks the proposed program only; it does not promise engine approval or successful execution.
- The existing MVP plan is a starting point, not evidence that its proposed interfaces or security properties already exist; verify them against the current code before implementation.
