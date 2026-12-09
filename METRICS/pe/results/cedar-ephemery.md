| Step | Spans | p50 | p95 | max |
|---|---:|---:|---:|---:|
| Cedar policy decision (`engine.cedar`) | 31 | 2.8 ms | 3.7 ms | 15.6 ms |
| one RPC call to the node (`engine.rpc`) | 233 | 715.3 ms | 1,740.9 ms | 2,558.3 ms |
| one model call (planner or extractor) (`pipeline.model_call`) | 7 | 4,528.0 ms | 6,038.1 ms | 6,038.1 ms |
| planning step (`pipeline.plan`) | 4 | 7,411.5 ms | 25.7 s | 25.7 s |
| whole wallet turn, including the user's prompts (`wallet.turn`) | 4 | 97.2 s | 338.7 s | 338.7 s |

Median pipeline.model_call is 1,619x a median Cedar decision.

Median wallet.turn is 34,740x a median Cedar decision.
