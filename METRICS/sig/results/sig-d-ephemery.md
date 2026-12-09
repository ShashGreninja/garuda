| Step | Count | p50 | p95 | max |
|---|---:|---:|---:|---:|
| one `eth_simulateV1` call | 4 | 811.1 ms | 1,123.2 ms | 1,123.2 ms |
| both simulations, per payment | 2 | 1,713.6 ms | 1,805.1 ms | 1,805.1 ms |
| any other node call (`engine.rpc`) | 229 | 715.3 ms | 1,742.1 ms | 2,558.3 ms |
| engine's handling of the payment, user's answers excluded | 2 | 78.2 s | 80.5 s | 80.5 s |
| engine's handling, user's answers included (`engine.message`) | 2 | 135.3 s | 172.1 s | 172.1 s |
| one model call (`pipeline.model_call`) | 7 | 4,528.0 ms | 6,038.1 ms | 6,038.1 ms |

Simulation share of the engine's own time per payment: median 2.2%, p95 2.2% (2 payments, 2.0 calls each).
