# Windows launcher toggle: start pibot-launcher.exe if needed, otherwise hide/show
# its main window via Win32 ShowWindow.
$ErrorActionPreference = "Stop"
$Root = Split-Path -Parent $PSScriptRoot
$Bin = Join-Path $Root "ui\target\release\pibot-launcher.exe"
if (-not (Test-Path $Bin)) {
    Write-Error "pibot-launcher.exe 未构建: $Bin"
    exit 1
}
$processes = @(Get-Process -Name "pibot-launcher" -ErrorAction SilentlyContinue)
if ($processes.Count -eq 0) {
    Start-Process -FilePath $Bin -WorkingDirectory $Root | Out-Null
    Start-Sleep -Milliseconds 900
    $processes = @(Get-Process -Name "pibot-launcher" -ErrorAction SilentlyContinue)
}
$proc = $processes | Select-Object -First 1
if (-not $proc) {
    Write-Error "未找到 pibot-launcher 进程"
    exit 1
}
Add-Type @"
using System;
using System.Runtime.InteropServices;
public static class PibotWin32 {
    [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr hWnd);
    [DllImport("user32.dll")] public static extern bool ShowWindow(IntPtr hWnd, int nCmdShow);
    [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr hWnd);
}
"@
$handle = $proc.MainWindowHandle
if ($handle -eq [IntPtr]::Zero) {
    Start-Sleep -Milliseconds 500
    $proc.Refresh()
    $handle = $proc.MainWindowHandle
}
if ($handle -eq [IntPtr]::Zero) {
    Write-Error "pibot-launcher 尚未创建主窗口"
    exit 1
}
if ([PibotWin32]::IsWindowVisible($handle)) {
    [PibotWin32]::ShowWindow($handle, 6) | Out-Null   # SW_MINIMIZE
} else {
    [PibotWin32]::ShowWindow($handle, 9) | Out-Null   # SW_RESTORE
    [PibotWin32]::SetForegroundWindow($handle) | Out-Null
}
