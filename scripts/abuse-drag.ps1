# Abusive window drag over an Oyna session, for measuring the control link and
# the ABR under a real workload. The drag grabs the mirrored Finder window by
# its title bar and throws it around at ~200 moves/second for twelve seconds.
#
# Run inside the interactive session (the scheduled task OynaAbuse does this):
#   powershell -NoProfile -ExecutionPolicy Bypass -File scripts\abuse-drag.ps1

Add-Type @"
using System;
using System.Runtime.InteropServices;
public class AbuseWin {
    [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr h);
    [DllImport("user32.dll")] public static extern bool SetCursorPos(int x, int y);
    [DllImport("user32.dll")] public static extern void mouse_event(uint flags, int dx, int dy, uint data, UIntPtr extra);
    [DllImport("user32.dll")] public static extern bool GetClientRect(IntPtr h, out RECT rect);
    [DllImport("user32.dll")] public static extern bool ClientToScreen(IntPtr h, ref POINT point);
    [StructLayout(LayoutKind.Sequential)] public struct RECT { public int Left, Top, Right, Bottom; }
    [StructLayout(LayoutKind.Sequential)] public struct POINT { public int X, Y; }
}
"@

$ErrorActionPreference = "Stop"
$logPath = "D:\projects\rust\oyna\abuse.log"
function Write-Log([string]$message) {
    Add-Content -Path $logPath -Value ("{0:HH:mm:ss.fff} {1}" -f (Get-Date), $message)
}

$LefDown = 0x0002
$LefUp = 0x0004

$proc = Get-Process Oyna.WinUI -ErrorAction Stop | Select-Object -First 1
$hwnd = $proc.MainWindowHandle
if ($hwnd -eq [IntPtr]::Zero) { throw "Oyna.WinUI has no main window" }
$foreground = [AbuseWin]::SetForegroundWindow($hwnd)
Start-Sleep -Milliseconds 400

$rect = New-Object AbuseWin+RECT
[void][AbuseWin]::GetClientRect($hwnd, [ref]$rect)
$origin = New-Object AbuseWin+POINT
[void][AbuseWin]::ClientToScreen($hwnd, [ref]$origin)

# The client area is the streamed Mac desktop plus a 36 px title strip, and the
# desktop is 2560x1440 points. Map a Mac point into client pixels.
$header = 36
$panelWidth = $rect.Right
$panelHeight = $rect.Bottom - $header
$scaleX = $panelWidth / 2560.0
$scaleY = $panelHeight / 1440.0

function Map-Point([double]$x, [double]$y) {
    $px = $origin.X + [int]($x * $scaleX)
    $py = $origin.Y + $header + [int]($y * $scaleY)
    return @($px, $py)
}

Write-Log ("hwnd={0} foreground={1} client={2}x{3} origin={4},{5} scale={6}x{7}" -f $hwnd, $foreground, $rect.Right, $rect.Bottom, $origin.X, $origin.Y, $scaleX, $scaleY)

# The Finder window sits at (200,200) with its title bar at the top; grab it
# well inside the bar so the press is not a resize edge.
$grab = Map-Point 600 414
Write-Log ("grab={0},{1}" -f $grab[0], $grab[1])
[void][AbuseWin]::SetCursorPos($grab[0], $grab[1])
Start-Sleep -Milliseconds 150
[AbuseWin]::mouse_event($LefDown, 0, 0, 0, [UIntPtr]::Zero)

$deadline = (Get-Date).AddSeconds(12)
$targets = @(
    (Map-Point 1300 900),
    (Map-Point 400 450),
    (Map-Point 1500 1100),
    (Map-Point 350 450)
)
$index = 0
$steps = 4
while ((Get-Date) -lt $deadline) {
    $to = $targets[$index % $targets.Count]
    $index++
    for ($step = 1; $step -le $steps; $step++) {
        $x = $grab[0] + [int](($to[0] - $grab[0]) * $step / $steps)
        $y = $grab[1] + [int](($to[1] - $grab[1]) * $step / $steps)
        [void][AbuseWin]::SetCursorPos($x, $y)
        Start-Sleep -Milliseconds 4
    }
    $grab = $to
}

[AbuseWin]::mouse_event($LefUp, 0, 0, 0, [UIntPtr]::Zero)
Write-Log "abuse drag finished"
