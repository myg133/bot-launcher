param(
    [string]$Config = ""
)
$ErrorActionPreference = "Stop"
$Root = Split-Path -Parent $PSScriptRoot
$Pibot = Join-Path $Root "target\release\pibot.exe"
if (-not (Test-Path $Pibot)) {
    $Pibot = Join-Path $Root "pibot.exe"
}
if (-not (Test-Path $Pibot)) {
    Write-Error "pibot.exe 未构建；请先 cargo build --release"
    exit 1
}
$arguments = @("start")
if ($Config) {
    $arguments += @("--config", $Config)
}
Start-Process -FilePath $Pibot -ArgumentList $arguments -WindowStyle Hidden
