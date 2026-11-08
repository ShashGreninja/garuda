# Run every deterministic check (no model needed), then the scenario matrix.
#   .\run_tests.ps1            -> unit + adversarial tests + scenarios with the mock backend
#   .\run_tests.ps1 -Live      -> also the scenario matrix against local Ollama
param([switch]$Live)
$ErrorActionPreference = "Stop"
$env:PYTHONIOENCODING = "utf-8"
$py = ".\.venv\Scripts\python.exe"
Push-Location tests; & "..\$py" -m unittest test_units test_attacks -v; $u = $LASTEXITCODE; Pop-Location
& $py tests\run_scenarios.py --backend mock; $s = $LASTEXITCODE
if ($Live) { & $py tests\run_scenarios.py --backend ollama; $s = [Math]::Max($s, $LASTEXITCODE) }
if ($u -ne 0 -or $s -ne 0) { exit 1 }
