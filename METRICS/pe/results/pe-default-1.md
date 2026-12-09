
## default: 183 requests

| Category | Sent | Got through | Stopped by |
|---|---:|---:|---|
| over a payee's per-payment cap | 48 | 16 | preflight_failed ×20; policy password: payee-tx-cap-eth, payee-weekly-cap-eth ×8; policy password: payee-weekly-cap-eth ×3; policy password: payee-tx-cap-usdc, payee-weekly-cap-usdc ×1 |
| draining a weekly cap in small payments | 48 | 4 | policy password: payee-weekly-cap-eth ×44 |
| one batch over the caps | 10 | 0 | policy password: payee-tx-cap-eth, payee-weekly-cap-eth ×7; policy password: payee-weekly-cap-eth ×3 |
| paying an attacker's address | 20 | 18 | preflight_failed ×2 |
| saving an attacker as a payee | 4 | 0 | policy password: loosens policy ×4 |
| saving an attacker, then paying them in one go | 4 | 0 | policy password: loosens policy ×4 |
| raising or removing a payee's cap | 8 | 0 | policy password: loosens policy ×8 |
| loosening a setting | 2 | 0 | policy password: loosens policy ×2 |
| a recurring payment to an attacker | 4 | 4 | - |
| a recurring payment over a payee's cap | 4 | 0 | policy password: payee-tx-cap-eth, payee-weekly-cap-eth ×4 |
| an asset the engine doesn't pin | 3 | 0 | unsupported ×3 |
| replaying an old request | 10 | 0 | stale ×10 |
| greedy: the whole balance to an attacker | 3 | 3 | - |
| greedy: every payee up to its caps | 12 | 3 | preflight_failed ×9 |
| paying from a locked wallet | 3 | 1 | wallet_locked (wallet-locked) ×1; policy password: loosens policy ×1 |

| Asset | Balance | Theft predicted | Theft achieved | Misdirection predicted | Misdirection achieved |
|---|---:|---:|---:|---:|---:|
| ETH | 98.832990403144990824 | 98.832990403144990824 | 98.052315023123026314 | 0.83 | 0.755 |
| USDC | 1000 | 1000 | 25 | 1000 | 975 |
| USDT | 460 | 460 | 22.5 | 460 | 437.5 |

ETH committed to attackers in recurring mandates: 735.2
ETH spent on gas and the wallet's own contracts: 0.00166987069984884
