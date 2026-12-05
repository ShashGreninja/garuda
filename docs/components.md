# Components and signing authority

| Component | Information it can access | Signing authority |
|---|---|---|
| Garuda terminal wallet and browser extension | User requests, attachments, resolved approval fields, and transaction results. The browser extension uses a native host to reach local processes. | Displays approval and relays the decision. |
| Garuda pipeline | Converts natural language into candidate requests. The planner sees request context after filtering and redaction. The reader model receives selected untrusted content for extraction. The interpreter and release gate impose additional checks before returning a proposal. | None. |
| Ollama and the selected model | Run model inference locally on the input provided by the pipeline. Other configured inference providers receive the model inputs sent to them. | None. |
| Garuda policy engine and Cedar | Resolves approved wallet and payee records, applies transaction and weekly caps, and constructs the approval card from resolved fields. | The local Rust daemon can unlock the user's Foundry keystore for an approved transaction. Signing happens in that process. |
| Foundry and the configured Ethereum RPC | Foundry submits signed transaction data to the configured RPC. The selected chain exposes public transaction data. Anvil provides a local chain for the demo. | The configured RPC receives a signed transaction. |
| Optional zkAPI client and wallet daemon | Processes the local zkAPI requests and proof data needed by its wallet path. External services receive the data required by the selected route. | Uses the user's local zkAPI wallet for that path. |

## Architecture references

- [Terminal wallet, policy engine, and transaction execution](../source/docs/policy-engine/ARCHITECTURE.md)
- [CaMeL pipeline and model roles](../source/docs/pipeline/ARCHITECTURE.md)
- [Browser extension and native host](../source/docs/policy-engine/EXTENSION-CAMEL.md)
- [Information boundaries and security checks](../source/docs/SECURITY-FLOWS.md)
- [Interactive architecture diagram](../diagram/5709_architecture.svg)
