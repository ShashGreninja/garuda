param(
    [Parameter(Mandatory)]
    [ValidateSet('claude', 'antigravity', 'gemini')]
    [string]$Agent,
    [Parameter(Mandatory)]
    [ValidatePattern('^[A-Za-z0-9_.-]+$')]
    [string]$Distribution,
    [switch]$Remove
)

$ErrorActionPreference = 'Stop'
$wsl = (Get-Command wsl.exe -ErrorAction Stop).Source
$linux = @('-d', $Distribution, '--cd', '/', '--exec')
$profilePath = & $wsl @linux wslpath -a ($env:USERPROFILE -replace '\\','/')
if ($LASTEXITCODE -or !$profilePath -or !$profilePath.StartsWith('/')) {
    throw 'WSL could not resolve the Windows profile directory.'
}
$setup = @('/opt/ef-pipeline/venv/bin/python', '-I', '/opt/ef-pipeline/app/installer/connect-agent.py',
    $Agent, '--windows-profile', $profilePath, '--wsl-distro', $Distribution)
if ($Remove) { $setup += '--remove' }
& $wsl @linux @setup
if ($LASTEXITCODE) { throw "Could not update the Windows $Agent settings." }
if (!$Remove) {
    Write-Output 'Open or restart the Windows client, check ef-wallet, and enter /garuda check my wallet balance.'
    Write-Output 'Keep wallet --agent open inside WSL for approval and the result.'
}
