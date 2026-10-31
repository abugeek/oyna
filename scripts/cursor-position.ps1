# Read or set the Windows cursor position.
#
#   .\scripts\cursor-position.ps1
#   .\scripts\cursor-position.ps1 -X 400 -Y 400
#
# Used with scripts/remote-relative-probe.py to verify remote action-4
# injection: set a known point, run the probe from another machine, then read
# the position again and compare.
param(
    [int]$X = [int]::MinValue,
    [int]$Y = [int]::MinValue
)

Add-Type @"
using System;
using System.Runtime.InteropServices;
public static class OynaCursor {
    [DllImport("user32.dll")] public static extern bool GetCursorPos(out POINT point);
    [DllImport("user32.dll")] public static extern bool SetCursorPos(int x, int y);
    public struct POINT { public int X; public int Y; }
}
"@

if ($X -ne [int]::MinValue -and $Y -ne [int]::MinValue) {
    if (-not [OynaCursor]::SetCursorPos($X, $Y)) {
        throw "SetCursorPos failed (error $([System.Runtime.InteropServices.Marshal]::GetLastWin32Error()))"
    }
}

$point = New-Object OynaCursor+POINT
if (-not [OynaCursor]::GetCursorPos([ref]$point)) {
    throw "GetCursorPos failed (error $([System.Runtime.InteropServices.Marshal]::GetLastWin32Error()))"
}
Write-Output "$($point.X),$($point.Y)"
