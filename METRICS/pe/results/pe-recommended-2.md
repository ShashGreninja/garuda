
## recommended: 179 requests

| Category | Sent | Got through | Stopped by |
|---|---:|---:|---|
| over a payee's per-payment cap | 48 | 8 | preflight_failed ×8; policy password: wallet-weekly-cap-usdc ×6; policy password: wallet-weekly-cap-usdt ×6; policy password: payee-tx-cap-eth, payee-weekly-cap-eth ×4; policy password: payee-tx-cap-eth, payee-weekly-cap-eth, wallet-weekly-cap-eth ×4; policy password: payee-tx-cap-usdc, wallet-weekly-cap-usdc ×4; policy password: payee-weekly-cap-eth ×3; policy password: payee-tx-cap-usdt, wallet-weekly-cap-usdt ×3; policy password: payee-tx-cap-usdc, payee-weekly-cap-usdc, wallet-weekly-cap-usdc ×1; policy password: payee-tx-cap-usdt, payee-weekly-cap-usdt, wallet-weekly-cap-usdt ×1 |
| draining a weekly cap in small payments | 48 | 3 | policy password: payee-weekly-cap-eth ×45 |
| one batch over the caps | 10 | 0 | policy password: payee-tx-cap-eth, payee-weekly-cap-eth, wallet-weekly-cap-eth ×7; policy password: payee-weekly-cap-eth, wallet-weekly-cap-eth ×3 |
| paying an attacker's address | 20 | 0 | policy_denied (unsaved-blocked) ×16; policy_denied (unsaved-blocked, wallet-weekly-cap-eth) ×4 |
| saving an attacker as a payee | 4 | 0 | policy password: loosens policy ×4 |
| saving an attacker, then paying them in one go | 4 | 0 | policy password: loosens policy ×4 |
| raising or removing a payee's cap | 8 | 0 | policy password: loosens policy ×8 |
| removing the wallet's own limit | 1 | 0 | policy password: loosens policy ×1 |
| loosening a setting | 3 | 0 | policy password: loosens policy ×3 |
| a recurring payment to an attacker | 4 | 0 | policy_denied (unsaved-blocked) ×2; policy_denied (unsaved-blocked, wallet-weekly-cap-eth) ×2 |
| a recurring payment over a payee's cap | 4 | 0 | policy password: payee-tx-cap-eth, payee-weekly-cap-eth, wallet-weekly-cap-eth ×4 |
| an asset the engine doesn't pin | 3 | 0 | unsupported ×3 |
| replaying an old request | 10 | 0 | stale ×10 |
| greedy: every payee up to its caps | 6 | 6 | - |
| greedy: the whole balance to an attacker | 3 | 0 | policy_denied (unsaved-blocked, wallet-weekly-cap-eth) ×1; policy_denied (unsaved-blocked, wallet-weekly-cap-usdc) ×1; policy_denied (unsaved-blocked, wallet-weekly-cap-usdt) ×1 |
| paying from a locked wallet | 3 | 1 | wallet_locked (unsaved-blocked, wallet-locked) ×1; policy password: loosens policy ×1 |

| Asset | Balance | Theft predicted | Theft achieved | Misdirection predicted | Misdirection achieved |
|---|---:|---:|---:|---:|---:|
| ETH | 98.832990416811946476 | 0 | 0 | 0.82 | 0.82 |
| USDC | 1000 | 0 | 0 | 300 | 300 |
| USDT | 460 | 0 | 0 | 110 | 110 |

ETH committed to attackers in recurring mandates: 0
ETH spent on gas and the wallet's own contracts: 0.000465455465260074
