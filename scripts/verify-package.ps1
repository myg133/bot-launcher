param(
    [string]$Root = "",
    [switch]$AllowMissingSidecar
)
$ErrorActionPreference = "Stop"

function Fail([string]$Message) {
    Write-Host "[fail] $Message" -ForegroundColor Red
    exit 1
}

function Ok([string]$Message) {
    Write-Host "[ok] $Message" -ForegroundColor Green
}

if (-not $Root) {
    $inside = Split-Path -Parent $PSScriptRoot
    if (Test-Path (Join-Path $inside "bin\bot-launcherd.exe")) {
        $Root = $inside
    } else {
        $repo = Split-Path -Parent $PSScriptRoot
        $candidate = Get-ChildItem -Path (Join-Path $repo "dist") -Directory -Filter "BotLauncher-*-windows-*" -ErrorAction SilentlyContinue |
            Sort-Object LastWriteTime -Descending |
            Select-Object -First 1
        if ($candidate) {
            $Root = $candidate.FullName
        }
    }
}
if (-not $Root -or -not (Test-Path $Root)) {
    Fail "package directory not found"
}
$Root = (Resolve-Path $Root).Path

$required = @(
    "bot-launcher.exe",
    "VERSION",
    "BUILD-INFO.txt",
    "config\config.json",
    "config\sidecar.json",
    "bin\bot-launcherd.exe",
    "bin\bot-launcher-ui.exe",
    "SHA256SUMS"
)
foreach ($relative in $required) {
    if (-not (Test-Path (Join-Path $Root $relative))) {
        Fail "missing $relative"
    }
}
if (-not $AllowMissingSidecar -and -not (Test-Path (Join-Path $Root "bin\agent-sidecar.exe"))) {
    Fail "missing bin\agent-sidecar.exe"
}
if (Test-Path (Join-Path $Root "bin\bot-launcher-visiond.exe")) {
    Ok "optional bot-launcher-visiond.exe included"
}

$sums = Join-Path $Root "SHA256SUMS"
foreach ($line in Get-Content $sums) {
    if (-not $line.Trim()) { continue }
    $parts = $line -split '\s+', 2
    if ($parts.Count -ne 2) { Fail "invalid SHA256SUMS line: $line" }
    $expected = $parts[0].ToLowerInvariant()
    $relative = $parts[1].Trim().Replace("/", "\")
    $path = Join-Path $Root $relative
    if (-not (Test-Path $path)) { Fail "file listed in SHA256SUMS missing: $relative" }
    $actual = (Get-FileHash -Path $path -Algorithm SHA256).Hash.ToLowerInvariant()
    if ($actual -ne $expected) { Fail "sha256 mismatch: $relative" }
}
Ok "SHA256SUMS verified"

$botLauncher = Join-Path $Root "bot-launcher.exe"
$version = (Get-Content (Join-Path $Root "VERSION")).Trim()
$buildInfo = Get-Content (Join-Path $Root "BUILD-INFO.txt") -Raw
if ($buildInfo -notmatch ("(?m)^version=" + [regex]::Escape($version) + "$")) {
    Fail "BUILD-INFO.txt version does not match VERSION"
}
& $botLauncher --version | Out-Null
if ($LASTEXITCODE -ne 0) { Fail "bot-launcher.exe --version failed" }
Ok "bot-launcher.exe --version = $version"

if (-not $AllowMissingSidecar) {
    & $botLauncher doctor --json | Out-Null
    if ($LASTEXITCODE -ne 0) { Fail "bot-launcher doctor reported failures" }
    Ok "bot-launcher doctor passed"
}
Write-Host "PASS package: $Root"
