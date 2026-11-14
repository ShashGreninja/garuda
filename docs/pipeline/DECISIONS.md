# Decisions

### D1. Use the Uniswap Trading API for indicative rates (2026-11-09)

- **Choice:** Fetch exact-input ETH/USDC quotes from `https://trade-api.gateway.uniswap.org/v1/quote`.
- **Reason:** The feature needs a current off-chain rate and does not need to implement pool discovery or swap execution.

### D2. Keep the provider quote-only (2026-11-09)

- **Choice:** Return validated rate data and never sign or broadcast transactions.
- **Reason:** Rate retrieval has a smaller trust and key-management surface and can be consumed independently by other pipeline features.

### D3. Use a provider-owned quote address (2026-11-09)

- **Choice:** Supply a fixed nonzero address internally when the caller does not provide one.
- **Reason:** Uniswap requires `swapper` in the quote schema, but indicative quote callers should not need to own or disclose a wallet address.
### D4. `recurring` may name how it is paid (2026-11-13)

- **Choice:** the `recurring` intent gains optional fields: `method` (`"7702"`, the default, or `"batch_payer"`), and for `"batch_payer"` only `deposit_cycles`, `align_days` (0 to 31) and `skip_missed`. The engine refuses the three with `"7702"`. See `docs/PIPELINE-OUTPUT.md` and the policy engine's D87.
- **Reason:** the policy engine can now pay a schedule from a deposit with its own executor key, besides letting each payee collect. The user picks per request; a pipeline that never sets `method` keeps today's behaviour.

### D5. One intent registry with metadata IDs and `requested_at` (2026-11-13)

- **Choice:** the pipeline emits every request, reads included, as an intent from `docs/PIPELINE-OUTPUT.md` section 3, each with `requested_at` (unix seconds of the prompt, the same for every part of one prompt) and optional `meta` keyed by the IDs in section 9. Intents the engine doesn't run yet are emitted anyway and come back `unsupported`. Independent parts of a prompt are separate submits sharing meta 200; dependent parts are a `sequence`. Tags are suggestions in `tags[]`; the card decides. See the policy engine's D91.
- **Reason:** features land in the engine without another pipeline change, and the engine records what was asked and when.

### D7. If/else folds into the plan; the model knows the date and how the engine works (2026-11-14)

- **Choice:** a conditional prompt becomes one plan with `if` items (a read: a wallet's balance, a payee's weekly cap left, or the first cell of an insight query; a comparison; `then` and `else` items). The interpreter runs the read, compares exact decimals and sends only the chosen branch; the value is shown to the user and never returned to the model. The Groq stub (`wallet/src/llm.rs`) does this today as `{"plan": [...]}`, `parts` kept as an alias. The system prompt now states today's date, how to turn "until <date>" into `counts`, and what the engine does (caps, cards, passwords, reads, what answers `unsupported`).
- **Reason:** CaMeL: the P-LLM writes the program once from the prompt alone, and data it never saw drives the branch. The engine keeps checking every request as usual, so a condition can't loosen a cap. Without the date the model picked a start in June 2026 and the engine refused every recurring prompt (`bad_request`, a start before today). D6 is on `policy-engine-daemon-access`.

### D8. The history schema lists three more tables (2026-11-15)

- **Choice:** `query schema` now also lists `receipts`, `node_errors` and `responses` (policy engine D96, PIPELINE-OUTPUT section 8), so the model may write `insight` SQL over what the chain and the engine answered. No intent or field changed, so nothing on the pipeline side needs to change.
- **Reason:** the engine now keeps receipts, node errors and its own answers; the user asked for them to be logged and readable.

### D9. A `wallet` intent for adding or creating a wallet (2026-11-15)

- **Choice:** the pipeline may emit `{"intent":"wallet","action":"add"|"create","name":"<name>"}` (PIPELINE-OUTPUT section 3, policy engine D98) when the user asks to add or make a wallet. Only the name: the keystore file is picked and the passwords typed on the engine's prompts. A request with a file path is refused.
- **Reason:** the user asked for wallets to be added from a prompt, without letting the model choose which file the engine reads.

### D10. ENS names as payees (2026-11-15)

- **Choice:** the pipeline may write an ASCII `.eth` name the user typed wherever a payee goes (`payees[]`, `tag_link.payee`, status `payees[]`) and as `payee_add.ens` instead of `address` (PIPELINE-OUTPUT sections 1 and 3.2, policy engine D99). It never writes a name the user didn't type, and never resolves one itself: the engine looks it up on Sepolia and shows the address on the card.
- **Reason:** the user asked for ENS names to be resolved; keeping the lookup in the engine means a model can't choose the address.
