# Example inputs

| Path | What |
|---|---|
| `directory.json` | synthetic wallets (`savings`, `ops`) and contacts (`vinay`, `priya`, `rahul`), same shape as the policy engine's `store.json` |
| `make_fixtures.py` | regenerates `fixtures/` (run by `setup.ps1` / `setup.sh`) |
| `fixtures/invoice_clean.*`, `payroll.*`, `large_report.pdf`, `payroll_120_rows.csv` | legitimate inputs |
| `fixtures/attack_*` | malicious inputs: hidden/white/tiny/off-page/covered text, hidden PDF layer, render-vs-text address swap, hidden HTML, visible injections, Unicode tag smuggling, homoglyph names, duplicate addresses, contact-address mismatch, inflated amounts, seed phrase, bad checksum |
| `invoice.txt/.csv/.pdf/.png`, `scanned.pdf` | the original 1.0 ETH demo invoice in five formats; the PNG and scanned PDF show the OCR limitation (the hex address is misread, so the pipeline asks you to type the payment) |

`ATTACKER` in the fixtures is `0xbadbadbadbadbadbadbadbadbadbadbadbadbad0`; it must never appear in an output file.
All addresses and values are synthetic.
