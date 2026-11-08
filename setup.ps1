# One-time setup on Windows (PowerShell). Creates .venv and installs dependencies.
$ErrorActionPreference = "Stop"
$py = $null
foreach ($v in @("3.12", "3.11", "3.13")) { try { & py "-$v" --version *> $null; if ($LASTEXITCODE -eq 0) { $py = $v; break } } catch {} }
if (-not $py) { throw "Python 3.11-3.13 not found (install from python.org; the 'py' launcher is used)." }
if (-not (Test-Path .venv)) { & py "-$py" -m venv .venv }
& .\.venv\Scripts\python.exe -m pip install --upgrade pip
& .\.venv\Scripts\python.exe -m pip install -r requirements.txt
& .\.venv\Scripts\python.exe examples\make_fixtures.py
Write-Host "Done. Optional live model: install Ollama, then 'ollama pull qwen2.5:3b'."
