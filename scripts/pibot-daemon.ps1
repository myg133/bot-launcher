# Start/ensure pibot-platformd.exe for Windows.
param(
    [string]$Config = (Join-Path (Split-Path -Parent $PSScriptRoot) "config.json")
)
$ErrorActionPreference = "Stop"
$Root = Split-Path -Parent $PSScriptRoot
$Bin = Join-Path $Root "target\release\pibot-platformd.exe"
if (-not (Test-Path $Bin)) {
    Write-Error "pibot-platformd.exe 未构建: $Bin"
    exit 1
}
if (-not (Test-Path $Config)) {
    Write-Error "缺少配置文件: $Config（可从 config.example.json 复制）"
    exit 1
}
try {
    $resp = Invoke-WebRequest -UseBasicParsing -Uri "http://127.0.0.1:9300/healthz" -TimeoutSec 1
    if ($resp.StatusCode -eq 200) { exit 0 }
} catch {}
$cache = Join-Path $Root ".cache"
New-Item -ItemType Directory -Force -Path $cache | Out-Null
$outLog = Join-Path $cache "platformd.log"
$errLog = Join-Path $cache "platformd.err.log"
$proc = Start-Process -FilePath $Bin -ArgumentList @($Config) -WorkingDirectory $Root -WindowStyle Hidden -RedirectStandardOutput $outLog -RedirectStandardError $errLog -PassThru
for ($i = 0; $i -lt 80; $i++) {
    try {
        $resp = Invoke-WebRequest -UseBasicParsing -Uri "http://127.0.0.1:9300/healthz" -TimeoutSec 1
        if ($resp.StatusCode -eq 200) {
            Set-Content -Path (Join-Path $cache "platformd.pid") -Value $proc.Id
            exit 0
        }
    } catch {}
    if ($proc.HasExited) {
        Write-Error "pibot-platformd 启动失败，日志: $(Join-Path $cache 'platformd.log')"
        exit 1
    }
    Start-Sleep -Milliseconds 100
}
Write-Error "pibot-platformd 未在超时内就绪"
exit 1
