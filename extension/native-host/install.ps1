param(
    [string]$ExtensionId = "",
    [ValidateSet("setgid", "demo")][string]$Mode = "setgid",
    [string]$Distro = "",
    [string]$HostPath = ""
)
$ErrorActionPreference = "Stop"

# The ID Chrome gives the extension is a function of the public `key` in manifest.json: SHA-256 of the
# DER key, first 16 bytes, each hex digit mapped 0-f to a-p. Deriving it keeps the manifest the one
# place the ID comes from.
if (-not $ExtensionId) {
    $mf = Get-Content -Raw (Join-Path $PSScriptRoot "..\manifest.json") | ConvertFrom-Json
    if (-not $mf.key) { throw "manifest.json has no key. Pass -ExtensionId (the ID shown in chrome://extensions)." }
    $hash = [System.Security.Cryptography.SHA256]::Create().ComputeHash([Convert]::FromBase64String($mf.key))
    $hex = -join ($hash[0..15] | ForEach-Object { $_.ToString("x2") })
    $ExtensionId = -join ($hex.ToCharArray() | ForEach-Object { [char](97 + [Convert]::ToInt32([string]$_, 16)) })
}
if ($ExtensionId -notmatch '^[a-p]{32}$') { throw "ExtensionId must be 32 letters a to p" }
Write-Host "Extension ID: $ExtensionId (from extension/manifest.json; it should match chrome://extensions)"

$dir = Join-Path $env:LOCALAPPDATA "ef-wallet"
New-Item -ItemType Directory -Force $dir | Out-Null
$bat = Join-Path $dir "wallet-host.bat"
$json = Join-Path $dir "com.ef.wallet.json"

$wsl = if ($Distro) { "wsl.exe -d $Distro" } else { "wsl.exe" }
if ($Mode -eq "setgid") {
    $hp = if ($HostPath) { $HostPath } else { "/usr/local/bin/wallet-host" }
    $cmd = "$wsl -e $hp"
}
else {
    $hp = if ($HostPath) { $HostPath } else { '$HOME/wallet-host' }
    # The host runs the copy in WSL's home, so refresh it from this repo (LF endings, or the shebang breaks).
    $wslArgs = @(); if ($Distro) { $wslArgs = @("-d", $Distro) }
    $wp = (& wsl.exe @wslArgs -e wslpath -a (Join-Path $PSScriptRoot "mock_pipeline.py")).Trim()
    & wsl.exe @wslArgs -e sh -c "tr -d '\r' < '$wp' > `$HOME/mock_pipeline.py && chmod +x `$HOME/mock_pipeline.py"
    if ($LASTEXITCODE -ne 0) { throw "Could not copy mock_pipeline.py into WSL" }
    $cmd = "$wsl -e sh -c ""WALLET_SOCKET=`$(ls -dt /tmp/wallet-demo.*/engine.sock | head -1) WALLET_PIPELINE=`$HOME/mock_pipeline.py exec $hp"""
}
[System.IO.File]::WriteAllText($bat, "@echo off`r`n$cmd`r`n", [System.Text.Encoding]::ASCII)

$manifest = [ordered]@{
    name            = "com.ef.wallet"
    description     = "AI Wallet native host"
    path            = $bat
    type            = "stdio"
    allowed_origins = @("chrome-extension://$ExtensionId/")
} | ConvertTo-Json
[System.IO.File]::WriteAllText($json, $manifest, (New-Object System.Text.UTF8Encoding $false))

reg.exe add "HKCU\Software\Google\Chrome\NativeMessagingHosts\com.ef.wallet" /ve /t REG_SZ /d "$json" /f | Out-Null
Write-Host "Installed ($Mode mode). Host: $bat"
Write-Host "Now reload the extension in chrome://extensions and reopen the side panel."