param(
    [Parameter(Mandatory)]
    [ValidatePattern('^[A-Za-z0-9_.-]+$')]
    [string]$Distribution
)

$ErrorActionPreference = 'Stop'
$codex = (Get-Command codex.exe -ErrorAction Stop).Source
$wsl = (Get-Command wsl.exe -ErrorAction Stop).Source
$linux = @('-d', $Distribution, '--cd', '/', '--exec')
$userName = (& $wsl @linux id -un)
if ($LASTEXITCODE -or !$userName -or $userName -eq 'root') {
    throw 'Open the WSL distro as the wallet owner before connecting Codex Desktop.'
}
$linuxHome = (& $wsl @linux printenv HOME)
if ($LASTEXITCODE -or !$linuxHome -or !$linuxHome.StartsWith('/')) {
    throw 'Windows Codex could not find the WSL wallet owner home directory.'
}

$walletReader = @'
import pathlib, tomllib
with (pathlib.Path.home() / ".codex/config.toml").open("rb") as f:
    print(tomllib.load(f)["mcp_servers"]["ef-wallet"]["env"]["PIPELINE_MCP_WALLETS"])
'@
$wallet = & $wsl @linux /opt/ef-pipeline/venv/bin/python -I -c $walletReader
if ($LASTEXITCODE -or !$wallet) {
    throw 'Select Codex in Garuda first so its WSL wallet configuration exists.'
}

$source = "\\wsl.localhost\$Distribution\opt\ef-pipeline\app\agent-skill\garuda\SKILL.md"
$skill = Join-Path $env:USERPROFILE '.agents/skills/garuda/SKILL.md'
$skillHash = (Get-FileHash -LiteralPath $source -Algorithm SHA256).Hash
if (Test-Path -LiteralPath $skill) {
    $installedHash = (Get-FileHash -LiteralPath $skill -Algorithm SHA256).Hash
    $knownHashes = @($skillHash,
        '9BE90849323E0F6E484E741257AAC4B8986468C1C9E2DFEBA82A22BC1B47EE4A',
        '237196E309E1A279960D91486A854DD2AA89311216A9813E80191BCE775CB0FC')
    if ($installedHash -notin $knownHashes) {
        throw 'The Windows Garuda skill has local edits. Resolve the conflict before replacing it.'
    }
}

$argsForServer = @('-d', $Distribution, '-u', $userName, '--cd', $linuxHome, '--exec',
    '/usr/bin/env', "PIPELINE_MCP_WALLETS=$wallet", '/usr/local/bin/wallet-mcp')
# Use the CLI's own config editor and verify an existing entry before changing any files.
$servers = & $codex mcp list --json
if ($LASTEXITCODE) { throw 'Windows Codex could not read its MCP settings.' }
$existing = @($servers | ConvertFrom-Json | Where-Object name -eq 'ef-wallet')
if ($existing.Count -gt 0) {
    $entry = $existing[0].transport
    if ($entry.command -ne $wsl -or
        (ConvertTo-Json -InputObject @($entry.args) -Compress) -cne (ConvertTo-Json -InputObject @($argsForServer) -Compress)) {
        throw 'Windows Codex already has a different ef-wallet entry.'
    }
    if (!$existing[0].enabled) { throw 'Enable ef-wallet in Windows Codex MCP settings.' }
} else {
    & $codex mcp add ef-wallet -- $wsl @argsForServer
    if ($LASTEXITCODE) { throw 'Windows Codex could not register the ef-wallet MCP server.' }
}
New-Item -ItemType Directory -Force -Path (Split-Path $skill) | Out-Null
Copy-Item -LiteralPath $source -Destination $skill -Force
Write-Output 'Open a new local Codex chat, type $ and select garuda, then enter check my wallet balance.'
