# PowerShell Test Runner for Ethereum LLM Camel Architecture
# Automatically executes in WSL2 where Linux seccomp and Python dependencies are installed.

param (
    [ValidateSet("all", "edge", "e2e", "files", "bench", "app")]
    [string]$Target = "bench"
)

$wslDir = "/mnt/c/Users/VICTUS/Downloads/ethereum_llm/ethereum_llm"

switch ($Target) {
    "bench" {
        Write-Host "Running 29 Official Benchmark Tests in WSL2..." -ForegroundColor Cyan
        wsl -d Ubuntu -- bash -c "cd $wslDir && python3 run_benchmarks.py"
    }
    "files" {
        Write-Host "Running All Document Types (TXT, CSV, PDF, PNG, Scanned PDF) in WSL2..." -ForegroundColor Cyan
        wsl -d Ubuntu -- bash -c "cd $wslDir && python3 scratch/test_all_files.py"
    }
    "edge" {
        Write-Host "Running 50 Prompt, Precision, Address & Attack Edge Cases in WSL2..." -ForegroundColor Cyan
        wsl -d Ubuntu -- bash -c "cd $wslDir && python3 scratch/edge_case_test.py"
    }
    "e2e" {
        Write-Host "Running Comprehensive 111-Test Suite in WSL2..." -ForegroundColor Cyan
        wsl -d Ubuntu -- bash -c "cd $wslDir && python3 scratch/e2e_test.py"
    }
    "app" {
        Write-Host "Starting Web Application on http://127.0.0.1:8765..." -ForegroundColor Green
        wsl -d Ubuntu -- bash -c "cd $wslDir && python3 app.py"
    }
    "all" {
        Write-Host "=== 1/3: Running Edge Cases ===" -ForegroundColor Cyan
        wsl -d Ubuntu -- bash -c "cd $wslDir && python3 scratch/edge_case_test.py"
        Write-Host "`n=== 2/3: Running All File Formats ===" -ForegroundColor Cyan
        wsl -d Ubuntu -- bash -c "cd $wslDir && python3 scratch/test_all_files.py"
        Write-Host "`n=== 3/3: Running Official Benchmarks ===" -ForegroundColor Cyan
        wsl -d Ubuntu -- bash -c "cd $wslDir && python3 run_benchmarks.py"
    }
}
