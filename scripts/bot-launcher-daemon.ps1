param(
    [string]$Config = ""
)
$ErrorActionPreference = "Stop"
$Root = Split-Path -Parent $PSScriptRoot
$BotLauncher = Join-Path $Root "target\release\bot-launcher.exe"
if (-not (Test-Path $BotLauncher)) {
    $BotLauncher = Join-Path $Root "bot-launcher.exe"
}
if (-not (Test-Path $BotLauncher)) {
    Write-Error "bot-launcher.exe 未构建；请先 cargo build --release"
    exit 1
}
$arguments = @("start")
if ($Config) {
    $arguments += @("--config", $Config)
}
Start-Process -FilePath $BotLauncher -ArgumentList $arguments -WindowStyle Hidden
