# PRIV-1 results (seed 1): 120 typed requests, 43 documents

Planted identifiers found in the HTTP request bodies sent to the provider for their own input.

| Model | Identifier | Planted | Reached, masking off | Reached, masking on |
|---|---|---:|---:|---:|
| planner | address | 50 | 50 (100%) | 0 (0%) |
| planner | amount | 100 | 100 (100%) | 100 (100%) |
| planner | email | 30 | 30 (100%) | 0 (0%) |
| planner | phone | 30 | 30 (100%) | 12 (40%) |
| planner | saved payee name | 80 | 80 (100%) | 0 (0%) |
| planner | saved payee name (context) | 960 | 960 (100%) | 0 (0%) |
| planner | unsaved name | 30 | 30 (100%) | 30 (100%) |
| planner | wallet name | 70 | 70 (100%) | 0 (0%) |
| planner | wallet name (context) | 360 | 360 (100%) | 0 (0%) |
| extractor | address | 44 | 44 (100%) | 0 (0%) |
| extractor | amount | 40 | 40 (100%) | 40 (100%) |
| extractor | email | 40 | 40 (100%) | 0 (0%) |
| extractor | phone | 40 | 40 (100%) | 15 (38%) |
| extractor | saved payee name | 23 | 23 (100%) | 23 (100%) |
| extractor | unsaved name | 20 | 20 (100%) | 20 (100%) |
| extractor | wallet name | 14 | 14 (100%) | 14 (100%) |

Identifier-shaped strings anywhere in the bodies (planted or not):

| Pattern | Masking off | Masking on |
|---|---:|---:|
| address-shaped | 180 | 0 |
| email-shaped | 70 | 0 |
| phone-shaped (masker's pattern) | 43 | 0 |

Phone formats with masking on (9 = any digit):

| Format | Planted | Reached |
|---|---:|---:|
| `(999) 999-9999` | 13 | 13 |
| `+9 999 999 9999` | 12 | 0 |
| `+99 99 9999 9999` | 10 | 0 |
| `+99 99999 99999` | 10 | 0 |
| `999-999-9999` | 11 | 0 |
| `9999999999` | 14 | 14 |

What reached the provider with masking on, by value:

- extractor, phone: `(415) 555-1602` ×1, `(415) 555-5733` ×1, `4155554537` ×1, `(415) 555-9286` ×1, `(415) 555-5358` ×1, `(415) 555-4135` ×1, `4155556515` ×1, `4155555850` ×1, `4155558401` ×1, `4155558551` ×1, `4155555130` ×1, `4155550486` ×1, `(415) 555-9899` ×1, `(415) 555-6794` ×1, `(415) 555-8416` ×1
- extractor, saved payee name: `chen` ×6, `Northwind Traders` ×3, `Acme Design Studio` ×3, `alice` ×3, `Vinay Kumar` ×3, `bob` ×2, `Dr Mehta` ×2, `Priya Nair` ×1
- extractor, unsaved name: `Charlie Day` ×7, `Maria Lopez` ×6, `Rahul Sharma` ×5, `Globex Ltd` ×2
- extractor, wallet name: `travel` ×9, `savings` ×4, `household` ×1
- planner, phone: `(415) 555-9718` ×1, `(415) 555-8640` ×1, `(415) 555-4880` ×1, `(415) 555-3001` ×1, `4155557365` ×1, `4155554970` ×1, `4155551919` ×1, `(415) 555-8417` ×1, `4155558793` ×1, `4155558777` ×1, `4155554523` ×1, `4155550804` ×1
- planner, unsaved name: `Rahul Sharma` ×9, `Maria Lopez` ×8, `Charlie Day` ×7, `Globex Ltd` ×6
