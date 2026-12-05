# Components and signing authority

Garuda builds the terminal and browser front ends, their native host, the proposal checks, and the local policy engine. It uses existing models and runtimes for inference, Cedar for policy evaluation, and Foundry and Ethereum RPC for Ethereum tooling and network access.

| Component | Information it can access | Signing authority |
|---|---|---|
| Garuda terminal wallet and browser extension | User requests, attachments, resolved approval fields, and transaction results. The browser extension uses a native host to reach local processes. | Displays approval and relays the decision. |
| Garuda pipeline | Converts natural language into candidate requests. The planner sees request context after filtering and redaction. The reader model receives selected untrusted content for extraction. The interpreter and release gate impose additional checks before returning a proposal. | None. |
| Ollama and the selected model | Run model inference locally on the input provided by the pipeline. Other configured inference providers receive the model inputs sent to them. | None. |
| Garuda policy engine and Cedar | The daemon resolves wallet and payee records, evaluates spending caps with Cedar, and builds the approval card from resolved fields. | For software signing, the daemon unlocks the user's local Foundry keystore after approval. With a Ledger, the user confirms on the device and the device signs. Cedar evaluates policy without access to signing keys. |
| Foundry and the configured Ethereum RPC | Foundry submits signed transaction data to the configured RPC. The selected chain exposes public transaction data. Anvil provides a local chain for the demo. | The configured RPC receives a signed transaction. |
| Optional zkAPI client and wallet daemon | Processes the local zkAPI requests and proof data needed by its wallet path. External services receive the data required by the selected route. | Uses the user's local zkAPI wallet for that path. |

## Information boundaries

The planner receives the user's request and handles for external content. The reader receives selected document or web text and returns typed values. The sandboxed pipeline has no access to keystores and sends proposals through the front end. The engine resolves recipient and amount before approval, and a configured remote model receives whichever input is sent to its role. Remote document extraction requires consent for the attachment. A web host sees the fetch, and an RPC provider sees chain queries and the signed transaction submitted to it. See the [security flows](../source/reference/SECURITY-FLOWS.md) for the controls and remaining exposure on each path.

## Architecture references

- [Terminal wallet, policy engine, and transaction execution](../source/reference/policy-engine/ARCHITECTURE.md)
- [CaMeL pipeline and model roles](../source/reference/pipeline/ARCHITECTURE.md)
- [Browser extension and native host](../source/reference/policy-engine/EXTENSION-CAMEL.md)
- [Information boundaries and security checks](../source/reference/SECURITY-FLOWS.md)
- [Interactive architecture diagram](../diagram/5709_architecture.svg)
