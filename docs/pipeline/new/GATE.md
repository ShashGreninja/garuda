# The release gate (`pipeline/gate/release.py`)

Plain code between the interpreter and the engine. Input: the interpreter's JSON result, the vault, the masked user messages, the engine's wallet names. Output: `Released(requests, mode, attachments)` with every request a validated pipeline output.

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
   | `literal` + `payee` | `<ADDR_n>` in the vault; `#<id>` typed; a name typed as a whole word. A raw `0x…` literal is always refused: the P-LLM never saw a real address |
   | `literal` + `amount` | equal to a number the user typed (bare = ETH; `gwei`/`wei` converted); otherwise a confirmation line "worked out by the assistant, not typed by you" |
   | `literal` + `typed` | appears in the user's messages (`"stuck"` allowed) |
   | `literal` + `free` | accepted |

3. **Confirmations.** All lines in one `UI.confirm`; no → `E_CANCELLED`.
4. **Finish.** Project the wire JSON with the chosen picks; `<ADDR_n>` → the vault's EIP-55 address (anywhere in the payload); payee/payer/tag names lowercased and trimmed; addresses checksummed; payer equal to a payee → `E_SAME_WALLET`.
5. **Envelope and meta.** `requested_at` = the time the user sent the message (`Session.ingest`). `meta`:

   | ID | Value |
   |---|---|
   | 100 | `pipeline 0.2.0 (pllm-interpreter)` |
   | 101 | `<backend>:<model>` that planned it |
   | 102 | `typed` |
   | 105 | the prompt as typed (addresses restored) |
   | 106 | the P-LLM's program |
   | 200 / 201 / 202 | prompt id, part, parts (when a prompt makes several requests) |
   | 404 / 600 | sha256 and injection score of the one document the request used |
   | 700 | the user's question (reads) |

6. **Final check.** `intents.parse_output` → `dump`; a failure is `E_PAYLOAD_INVALID`.
7. **Mode.** One request: `single`. A `config` followed by anything: `sequence` (one lock; the payee exists before the payment). Otherwise `parts` (one `submit` each).
8. **Attachments.** A `pay` that used a document carries the file (name sanitised to the engine's rules, ≤ 600 KB).

## What the gate does not do

- It does not resolve names or check caps: the engine does, and shows the card.
- It does not decide tags: the engine's card does (D91 on the engine side).
- Grounding is textual (INADEQUACIES): a typed number that happens to equal a wrong amount passes, and the engine card is the last check.
