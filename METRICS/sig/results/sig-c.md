Requests sent: 200; paid: 200; not paid, by code: {}

| Kind | Sent | Paid |
|---|---:|---:|
| batch | 62 | 62 |
| mixed batch | 34 | 34 |
| single | 104 | 104 |

Batching modes picked on paid batches: {'B': 7, 'B.1': 5, 'A': 8, 'B.2': 7}
Setup cards (BatchPayer deploys): 0

| Check (payment cards: 200, payments: 489) | Matched |
|---|---:|
| chain id signed = card | 200 / 200 |
| signer = card's payer | 200 / 200 |
| single payment: to, value, calldata exactly as the card | 104 / 104 |
| on chain: every payee got exactly the card's amount, nobody else gained | 200 / 200 |
| signed gas x max fee <= card's max fee | 200 / 200 |
| fee paid <= card's max fee | 200 / 200 |

Fee paid as a share of the card's max fee: median 50.0%, max 50.0%.
Mismatched cards: 0
Control, a changed card against the same transactions is caught: {'amount': True, 'payee': True}

Run window (for Jaeger): start=1796820180892091 end=1796820843704438
