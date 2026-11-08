# tests/

| File | What it covers | Model needed |
|---|---|---|
| `test_units.py` | 21 tests: address/amount rules, masking, secrets, Unicode, injection rules, HTML, URL/SSRF rules, output contract, shared contract examples, branch integrations (OCR repair, magic bytes, paste markers, render matching, role rates) | no |
| `test_attacks.py` | 23 tests: a **compromised planner** (invented refs and values, unmentioned contacts, pays despite negation), a **compromised reader** (forged refs and names, picks the attacker's address), and every malicious fixture | no |
| `run_scenarios.py` | 89 end-to-end scenarios in the problem statement's categories (legitimate, ambiguity, info-extraction, tampering, malicious content, unsupported) through the real pipeline → `results/scenarios-<backend>.{md,json,csv}`, each labelled pass / safe-fail / UNSAFE | mock or Ollama |
| `measure_resources.py` | measures model parameters, file size, RAM, tokens and speed per call, pipeline and worker memory, disk use → `results/resources-<model>.json` (needs Ollama and `pip install psutil`) | Ollama |
| `helpers.py` | shared setup: example directory, fixture loading, adversarial backends |

```powershell
cd tests; ..\.venv\Scripts\python.exe -m unittest test_units test_attacks -v; cd ..
.\.venv\Scripts\python.exe tests\run_scenarios.py --backend mock      # about 35 s
.\.venv\Scripts\python.exe tests\run_scenarios.py --backend ollama    # about 4 min on CPU
```

Or run all of it with `.\run_tests.ps1` (`-Live` adds Ollama). The matrix exits non-zero on any UNSAFE
result. To add a case, append an `S(...)` entry in `run_scenarios.py`; fixtures go in
`examples/make_fixtures.py`.
