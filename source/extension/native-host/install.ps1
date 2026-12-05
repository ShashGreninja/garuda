param(
    [string]$ExtensionId = "",
    [ValidateSet("setgid", "demo")][string]$Mode = "setgid",
    [string]$Distro = "",
    [string]$HostPath = "",
    [switch]$Uninstall
)
$ErrorActionPreference = "Stop"

$dir = Join-Path $env:LOCALAPPDATA "ef-wallet"
$bat = Join-Path $dir "wallet-host.bat"
$json = Join-Path $dir "com.ef.wallet.json"
$registryKey = "HKCU:\Software\Google\Chrome\NativeMessagingHosts\com.ef.wallet"
if ($Uninstall) {
    if (Test-Path -LiteralPath $registryKey) { Remove-Item -LiteralPath $registryKey }
    foreach ($path in @($bat, $json)) {
        if (Test-Path -LiteralPath $path) { Remove-Item -LiteralPath $path }
    }
    return
}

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

New-Item -ItemType Directory -Force $dir | Out-Null

if ($Distro -and $Distro -notmatch '^[a-zA-Z0-9_. -]+$') { throw "Invalid WSL distribution name." }
$wsl = if ($Distro) { "wsl.exe -d `"$Distro`"" } else { "wsl.exe" }
if ($Mode -eq "setgid") {
    $hp = if ($HostPath) { $HostPath } else { "/usr/local/bin/wallet-host" }
    $cmd = "$wsl -e ""$hp"""
}
else {
    $hp = if ($HostPath) { "'" + $HostPath.Replace("'", "'\''") + "'" } else { '$HOME/wallet-host' }
    $cmd = "$wsl -e sh -c ""WALLET_SOCKET=`$(ls -dt /tmp/wallet-demo.*/engine.sock | head -1) exec $hp"""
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
if ($LASTEXITCODE -ne 0) { throw "Chrome native host registration failed." }
Write-Host "Installed ($Mode mode). Host: $bat"
Write-Host "Now reload the extension in chrome://extensions and reopen the side panel."
