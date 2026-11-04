param(
    [string]$Action = "yes",
    [int]$DurationSec = 3600
)
$ErrorActionPreference = "SilentlyContinue"
$log = "C:\Windows\Temp\oyna-dialog.log"

Add-Type -TypeDefinition @"
using System;
using System.Runtime.InteropServices;
using System.Text;
public static class OynaDialogWin {
    public delegate bool EnumWindowsProc(IntPtr hWnd, IntPtr lParam);
    [DllImport("user32.dll")] public static extern bool EnumWindows(EnumWindowsProc lpEnumFunc, IntPtr lParam);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern int GetWindowText(IntPtr hWnd, StringBuilder text, int count);
    [DllImport("user32.dll")] public static extern IntPtr GetDlgItem(IntPtr hDlg, int nIDDlgItem);
    [DllImport("user32.dll")] public static extern bool PostMessage(IntPtr hWnd, uint msg, IntPtr wParam, IntPtr lParam);
}
"@

$deadline = (Get-Date).AddSeconds($DurationSec)
while ((Get-Date) -lt $deadline) {
    [OynaDialogWin]::EnumWindows({
        param($h, $l)
        $title = New-Object System.Text.StringBuilder 512
        [void][OynaDialogWin]::GetWindowText($h, $title, $title.Capacity)
        $s = $title.ToString()
        if ($s -eq "Pair a new device" -or $s.StartsWith("Oyna connection request")) {
            $button = [OynaDialogWin]::GetDlgItem($h, 6) # IDYES
            if ($button -ne [IntPtr]::Zero) {
                [void][OynaDialogWin]::PostMessage($button, 0x00F5, [IntPtr]::Zero, [IntPtr]::Zero)
                Add-Content -Path $log -Value ("{0:HH:mm:ss.fff} Clicked Yes on {1} (hwnd={2})" -f (Get-Date), $s, $h)
            }
        } elseif ($s.StartsWith("Remember")) {
            $button = [OynaDialogWin]::GetDlgItem($h, 7) # IDNO: this visit only, skips Windows Hello
            if ($button -ne [IntPtr]::Zero) {
                [void][OynaDialogWin]::PostMessage($button, 0x00F5, [IntPtr]::Zero, [IntPtr]::Zero)
                Add-Content -Path $log -Value ("{0:HH:mm:ss.fff} Clicked No (visit only) on {1} (hwnd={2})" -f (Get-Date), $s, $h)
            }
        }
        return $true
    }, [IntPtr]::Zero) | Out-Null
    Start-Sleep -Milliseconds 100
}
