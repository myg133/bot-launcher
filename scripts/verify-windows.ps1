param(
    [string]$Root = "",
    [switch]$Exercise
)
$ErrorActionPreference = "Stop"

if ($PSVersionTable.PSVersion.Major -ge 6) {
    if (-not $IsWindows) { throw "This validation script must run on Windows." }
} elseif ([Environment]::OSVersion.Platform -ne [PlatformID]::Win32NT) {
    throw "This validation script must run on Windows."
}

$scriptDir = $PSScriptRoot
if (-not $Root) {
    $inside = Split-Path -Parent $scriptDir
    if (Test-Path (Join-Path $inside "bin\bot-launcherd.exe")) {
        $Root = $inside
    } else {
        $repo = Split-Path -Parent $scriptDir
        $candidate = Get-ChildItem -Path (Join-Path $repo "dist") -Directory -Filter "BotLauncher-*-windows-*" -ErrorAction SilentlyContinue |
            Sort-Object LastWriteTime -Descending |
            Select-Object -First 1
        if ($candidate) { $Root = $candidate.FullName }
    }
}
if (-not $Root -or -not (Test-Path $Root)) { throw "package directory not found" }
$Root = (Resolve-Path $Root).Path

$verify = Join-Path $scriptDir "verify-package.ps1"
if (-not (Test-Path $verify)) {
    $verify = Join-Path $Root "scripts\verify-package.ps1"
}
& $verify -Root $Root
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

$botLauncher = Join-Path $Root "bot-launcher.exe"
& $botLauncher doctor --json
if ($LASTEXITCODE -ne 0) { throw "bot-launcher doctor failed" }

if ($Exercise) {
    $started = $false
    try {
        Start-Process -FilePath $botLauncher -ArgumentList @("start") -WindowStyle Hidden
        $started = $true
        $online = $false
        for ($i = 0; $i -lt 60; $i++) {
            try {
                $health = Invoke-RestMethod -Uri "http://127.0.0.1:9300/healthz" -TimeoutSec 1
                if ($health.ok) { $online = $true; break }
            } catch {
            }
            Start-Sleep -Milliseconds 500
        }
        if (-not $online) { throw "platformd did not become healthy" }
        & $botLauncher status
        if ($LASTEXITCODE -ne 0) { throw "bot-launcher status failed" }
        & $botLauncher doctor --json
        if ($LASTEXITCODE -ne 0) { throw "bot-launcher doctor failed after start" }
        & $botLauncher toggle-quick
        Start-Sleep -Seconds 2
        & $botLauncher hide
    } finally {
        if ($started) {
            & $botLauncher stop | Out-Null
        }
    }
}

Write-Host ""
Write-Host "Manual Windows checklist (not safely automatable in CI):"
Write-Host "  1. bot-launcher.exe start: tray icon appears, pet appears without black background."
Write-Host "  2. Global hotkey opens quick bubble; click pet opens quick; double click opens full."
Write-Host "  3. Chinese IME composition works in quick and full input fields."
Write-Host "  4. Window drag/resize, tray settings, and stop/restart preserve config/data."
Write-Host "  5. Real engine CLI (pi/omp/mcode) is found on PATH or configured sidecar engine."
Write-Host "PASS Windows package validation: $Root"
