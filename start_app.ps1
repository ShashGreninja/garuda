# Launch Ethereum LLM Web Intake Server
Write-Host "Starting Ethereum LLM Web App on http://127.0.0.1:8765..." -ForegroundColor Green
Write-Host "Press Ctrl+C to stop the server." -ForegroundColor Yellow
$wslDir = "/mnt/c/Users/VICTUS/Downloads/ethereum_llm/ethereum_llm"
wsl -d Ubuntu -- bash -c "cd $wslDir && python3 app.py"
