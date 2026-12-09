| Step | Count | p50 | p95 | max |
|---|---:|---:|---:|---:|
| one `eth_simulateV1` call | 400 | 49.3 ms | 58.3 ms | 82.4 ms |
| both simulations, per payment | 200 | 100.0 ms | 111.9 ms | 133.7 ms |
| any other node call (`engine.rpc`) | 6203 | 45.3 ms | 69.7 ms | 43.9 s |
| engine's handling of the payment, user's answers excluded | 200 | 2,292.6 ms | 4,997.1 ms | 6,518.0 ms |
| engine's handling, user's answers included (`engine.message`) | 200 | 2,293.0 ms | 4,997.7 ms | 6,519.5 ms |

Simulation share of the engine's own time per payment: median 4.1%, p95 4.8% (200 payments, 2.0 calls each).
