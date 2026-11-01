param(
    [string]$TitleLike = 'Oyna *'
)

Add-Type -AssemblyName UIAutomationClient
Add-Type -AssemblyName UIAutomationTypes

Add-Type @"
using System;
using System.Runtime.InteropServices;
public static class OynaInputWin {
    [StructLayout(LayoutKind.Sequential)]
    public struct RECT { public int Left; public int Top; public int Right; public int Bottom; }
    [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr hwnd, out RECT rect);
    [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr hwnd);
    [DllImport("user32.dll")] public static extern bool SetCursorPos(int x, int y);
    [DllImport("user32.dll")] public static extern void mouse_event(uint flags, uint dx, uint dy, uint data, UIntPtr extra);
    [DllImport("user32.dll")] public static extern void keybd_event(byte vk, byte scan, uint flags, UIntPtr extra);
}
"@

$logPath = 'D:\projects\rust\oyna\winui-input.txt'
Remove-Item $logPath -ErrorAction SilentlyContinue
function Write-Log([string]$text) { Add-Content -Path $logPath -Value "$(Get-Date -Format o) $text" }

function Find-Window([int]$processId, [string]$nameLike) {
    $desktop = [System.Windows.Automation.AutomationElement]::RootElement
    $condition = New-Object System.Windows.Automation.PropertyCondition(
        [System.Windows.Automation.AutomationElement]::ProcessIdProperty, $processId)
    $windows = $desktop.FindAll([System.Windows.Automation.TreeScope]::Children, $condition)
    foreach ($window in $windows) {
        if ($window.Current.Name -like $nameLike) { return $window }
    }
    return $null
}

try {
    $process = Get-Process Oyna.WinUI | Select-Object -First 1
    $session = Find-Window $process.Id $TitleLike
    if ($null -eq $session) { Write-Log 'session window not found'; exit 1 }
    $handle = $session.Current.NativeWindowHandle
    [OynaInputWin]::SetForegroundWindow($handle) | Out-Null
    Start-Sleep -Milliseconds 700

    $rect = New-Object OynaInputWin+RECT
    [OynaInputWin]::GetWindowRect($handle, [ref]$rect) | Out-Null
    $x = $rect.Left + [int](($rect.Right - $rect.Left) / 2)
    $y = $rect.Top + 140
    Write-Log "window $($rect.Left),$($rect.Top)-$($rect.Right),$($rect.Bottom) click=$x,$y"

    [OynaInputWin]::SetCursorPos($x, $y) | Out-Null
    [OynaInputWin]::mouse_event(0x0001, 0, 0, 0, [UIntPtr]::Zero)
    Start-Sleep -Milliseconds 150
    [OynaInputWin]::mouse_event(0x0002, 0, 0, 0, [UIntPtr]::Zero)
    Start-Sleep -Milliseconds 80
    [OynaInputWin]::mouse_event(0x0004, 0, 0, 0, [UIntPtr]::Zero)
    Start-Sleep -Milliseconds 200

    [OynaInputWin]::keybd_event(0x41, 0, 0, [UIntPtr]::Zero)
    Start-Sleep -Milliseconds 60
    [OynaInputWin]::keybd_event(0x41, 0, 0x0002, [UIntPtr]::Zero)
    Write-Log 'input sent'
} catch {
    Write-Log "error: $_"
    Write-Log $_.ScriptStackTrace
}
