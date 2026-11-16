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

### D6. The pipeline is a helper behind the front end (2026-11-13)

- **Choice:** the pipeline never connects to `engine.sock`. The front end (the terminal `wallet`, later the extension bridge) starts it and talks JSON lines over stdin and stdout: the pipeline answers with requests, and sends a `query` line when it needs engine data mid-plan; the front end forwards it and returns the answer. See the policy engine's D94.
- **Reason:** the approval card and the keystore password stay in the front end the user typed into, and the pipeline needs no socket access.

### D7. If/else folds into the plan; the model knows the date and how the engine works (2026-11-14)

- **Choice:** a conditional prompt becomes one plan with `if` items (a read: a wallet's balance, a payee's weekly cap left, or the first cell of an insight query; a comparison; `then` and `else` items). The interpreter runs the read, compares exact decimals and sends only the chosen branch; the value is shown to the user and never returned to the model. The Groq stub (`wallet/src/llm.rs`) does this today as `{"plan": [...]}`, `parts` kept as an alias. The system prompt now states today's date, how to turn "until <date>" into `counts`, and what the engine does (caps, cards, passwords, reads, what answers `unsupported`).
- **Reason:** CaMeL: the P-LLM writes the program once from the prompt alone, and data it never saw drives the branch. The engine keeps checking every request as usual, so a condition can't loosen a cap. Without the date the model picked a start in June 2026 and the engine refused every recurring prompt (`bad_request`, a start before today).

### D8. Payment requests: create, mark paid, cancel, read (2026-11-14)

- **Choice:** "ask X to pay me", "request money from X", "invoice X" is `{"intent":"request","wallet":null,"counterparty":"<name or address>","amount":"<ETH>"}`, never `pay`; "X paid me" is `{"intent":"request","action":"mark_paid","id":<n>}` and "cancel my request to X" is `{"intent":"request","action":"cancel","id":<n>}`, with the number from `query context`'s `requests` labels; "has X paid me" and "my requests" are `status` with section `requests`. The Groq stub (`wallet/src/llm.rs`) and the mock (`request 0.5 eth from alice`, `ask alice for 0.5`, `requests`, `mark request 3 paid`, `cancel request 3`) do this today. See the policy engine's D102.
- **Reason:** the engine resolves the names and shows the card, so the model only names who and how much, the same as for a payment. The engine doesn't check the chain, so "paid" comes from the user, and the card confirms it.

### D9. The history schema lists three more tables (2026-11-15)

- **Choice:** `query schema` now also lists `receipts`, `node_errors` and `responses` (policy engine D103, PIPELINE-OUTPUT section 8), so the model may write `insight` SQL over what the chain and the engine answered. No intent or field changed, so nothing on the pipeline side needs to change.
- **Reason:** the engine now keeps receipts, node errors and its own answers; the user asked for them to be logged and readable.

### D10. A `wallet` intent for adding a wallet (2026-11-15)

- **Choice:** the pipeline may emit `{"intent":"wallet","action":"add","name":"<name>"}` (PIPELINE-OUTPUT section 3, policy engine D105) when the user asks to add a wallet. There is no `create`: a request to make a new wallet gets no intent, and the user makes the key with `cast wallet new`, then adds it. Only the name: the keystore file is picked and the passwords typed on the engine's prompts. A request with a file path is refused.
- **Reason:** the user asked for wallets to be added from a prompt, without letting the model choose which file the engine reads.

### D11. ENS names as payees (2026-11-15)

- **Choice:** the pipeline may write an ASCII `.eth` name the user typed wherever a payee goes (`payees[]`, `tag_link.payee`, status `payees[]`) and as `payee_add.ens` instead of `address` (PIPELINE-OUTPUT sections 1 and 3.2, policy engine D106). It never writes a name the user didn't type, and never resolves one itself: the engine looks it up on Sepolia and shows the address on the card.
- **Reason:** the user asked for ENS names to be resolved; keeping the lookup in the engine means a model can't choose the address.

### D12. `activity`: what the chain saw, not what the engine sent (2026-11-15)

- **Choice:** "money I received", "did X pay me", "payments from my other app", "transactions not in my history" are `{"intent":"activity","direction":"in"|"out"|"all","counterparty":...,"unsynced":true|false,"since":"7d"|"YYYY-MM-DD"|null}` (PIPELINE-OUTPUT 3.7, policy engine D112). "Show my payments" stays `history`. "Has X paid me" moves from `status` `requests` to `activity` with `direction: "in"` and `counterparty: X`; the engine says which open request the transfer fits. "X paid me" (the user says so) stays `request` `mark_paid`.
- **Reason:** the engine can now look on chain (Ephemery, through the indexer), so a question about receiving money is answered from the chain, not from the user's word. The rows go to the user, never back to the model, like the other reads.

### D13. "My transactions" is `history`, which now includes the chain (2026-11-15)

- **Choice:** "my last N transactions", "recent payments" is `history` with `limit: N`, never `insight`. On Ephemery the engine adds the chain's transfers to the rows (policy engine D114). "How much did I spend / receive" and "how many transactions" are `insight` over the view `all_transfers`, never `transactions` alone: a payment from the same address through another app is still the user's.
- **Reason:** one place for the list the user expects, with money received in it, and a table the model can SELECT from for totals. The model never sees the rows.

### D14. Lists by direction, last-N in a subquery, and one retry after a refused read (2026-11-15)
- **Choice:** "list my expenses / expenditure / outgoing payments" is `{"intent":"history","direction":"out"}`, "money I received" `direction: "in"` (policy engine D115); "the last transaction(s)" with no number is one. Totals of the last N choose the rows in a subquery: `SELECT coalesce(sum(amount_gwei),0) AS spent_gwei FROM (SELECT amount_gwei FROM all_transfers WHERE direction='out' ... ORDER BY at DESC LIMIT N)`; times compare with `unixepoch(...)`; counts are `count(*)`; the other side is named and grouped by `counterparty`; amounts keep a `_gwei` or `_wei` name and are never divided. The Groq/Ollama stub (`wallet/src/llm.rs`) carries these as rules and question → answer examples, and before sending: rewrites SQL with `engine_proto::sql` (`fix_sql`, also for `if` conditions) and drops a stray trailing `}`; reads an answer whose only key is a read intent (`{"status":["requests"]}`) as that intent; turns `history` `status: "sent"` into `direction: "out"`; and takes a request written inside a `chat` line. When the engine refuses the model's SQL (`refused`, "query refused") or its read (`bad_request`), the turn leaves the chat history and the model is asked once more with the engine's error (`retry_prompt`). The wallet shows `*_wei` columns in ETH, like `*_gwei`. `wallet/src/eval.rs` is the live check: `WALLET_LLM=ollama cargo test -p wallet --release eval -- --ignored --nocapture` (`EVAL_ONLY=<text>` for a subset).
- **Reason:** the 9B local model copied example numbers, summed for "how many", grouped by a column that is NULL for unsaved addresses and compared Unix seconds with text; examples fixed most of it, and the code fixes the shapes no prompt makes reliable. 24 of the eval's 96 phrasings are held out (unlike any example); 23 pass. The engine still re-checks every request and every payment has a card.
