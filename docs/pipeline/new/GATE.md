# The release gate (`pipeline/gate/release.py`)

Plain code between the interpreter and the engine. Input: the interpreter's JSON result, the vault, the masked user messages, the engine's wallet names. Output: `Released(requests, mode, attachments)`: every request a validated pipeline output (in mode `plan`, nested in if-items), and `attachments` as `{top-level index: ["$doc1", ...]}`, the document handles a `pay` used. The wallet holds the files and adds them (PIPELINE-STDIO `reply.attach`).

## Steps

1. **Picks.** For each pick group used by a request: show the document's candidate records (code-formatted, with a taint note) and ask the user to choose one (`UI.choose`). No choice → `E_CANCELLED`.
2. **Field checks**, per value, by the field's kind and untrusted policy (CATALOG.md):

   | Provenance | Check |
   |---|---|
   | `untrusted` + `never` | `E_FLOW_BLOCKED` |
   | `untrusted` + `confirm` | a confirmation line: `<field> = <value> (read from <file>) [unverified parts]` |
   | `untrusted` + `free` | accepted |
   | `config`, `tool` | accepted |
   | `literal` + `payer` | must be a wallet the engine lists, else `E_UNGROUNDED` |
   | `literal` + `payee` | `<ADDR_n>` in the vault; `#<id>` typed; a name typed as a whole word; an ENS name typed whole. A raw `0x…` literal is always refused: the P-LLM never saw a real address |
   | `literal` + `request_id` | a number the user typed, or the `#<n>` of a `query context` request label (`GateInput.request_labels`) |
   | `literal` + `amount` | equal to a number the user typed (bare = ETH; `gwei`/`wei` converted); otherwise a confirmation line "worked out by the assistant, not typed by you" |
   | `literal` + `typed` | appears in the user's messages (`"stuck"` allowed) |
   | `literal` + `asset` | `ETH`, or a token symbol the user typed (`usdc`, `usdt`, `20usdt`); the model never picks a token on its own (D110, D112). Amounts typed as `20 usdt`, `20 dollars`, `$20` count as typed `20`. After all fields, `_ground_assets` refuses a typed token the plan pays as ETH (D111), and dollars with no token typed (D112) |
   | `literal` + `free` | accepted |

3. **Confirmations.** All lines in one `UI.confirm`; no → `E_CANCELLED`.
4. **Finish.** Project the wire JSON with the chosen picks; `<ADDR_n>` → the vault's EIP-55 address (anywhere in the payload); payee/payer/tag/ENS names lowercased and trimmed; addresses checksummed; payer equal to a payee, or a request's `wallet` equal to its `counterparty` → `E_SAME_WALLET`.
   **Conditions.** Each `if` the program planned (`result.conds`): its argument is checked like the field it names (`wallet` like a payer, `payee` like a payee, `sql` free), its number like an amount (not typed → a confirmation line), then it becomes `{"read", <arg>, "op", "value"}`.
5. **Envelope and meta.** `requested_at` = the time the user sent the message (`Session.ingest`). `meta`:

   | ID | Value |
   |---|---|
   | 100 | `pipeline 0.2.0 (pllm-interpreter)` |
   | 101 | `<backend>:<model>` that planned it |
   | 102 | `typed` |
   | 105 | the prompt as typed (addresses restored) |
   | 106 | the P-LLM's program |
   | 200 / 201 / 202 | prompt id, part, parts (when a prompt makes several requests, or any plan; in a plan every request written is numbered, in branches not taken too) |
   | 404 / 600 | sha256 and injection score of the one document the request used |
   | 700 | the user's question (reads) |

6. **Final check.** `intents.parse_output` → `dump`; a failure is `E_PAYLOAD_INVALID`.
7. **Mode.** Any request inside a condition: `plan`, whose items are requests and `{"if": {...}, "then": [items], "else": [items]}` in program order (PIPELINE-STDIO `reply`; the wallet reads the value and runs one branch). Otherwise one request: `single`. A `directory` followed by anything: `sequence` (one lock; the payee exists before the payment); a `network` request in it is refused (`E_PLAN_REJECTED`), as the engine refuses it as a step. Otherwise `parts` (one `submit` each). A `settings` request with any other request, in any mode or branch, is refused first (`_settings_alone`, `E_PLAN_REJECTED`), the detail naming the change and saying to send it on its own (D65).
8. **Attachments.** A top-level `pay` that used an attached file carries its handle (`$docN`); web pages and pastes have no file. A `pay` inside a plan branch carries none (the `attach` map indexes top-level items only).

## What the gate does not do

- It does not resolve names or check caps: the engine does, and shows the card.
- It does not decide tags: the engine's card does (D91 on the engine side).
- Grounding is textual (INADEQUACIES): a typed number that happens to equal a wrong amount passes, and the engine card is the last check.
