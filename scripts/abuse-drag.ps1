# Abusive window drag over an Oyna session, driven with the same relative
# motion a physical mouse produces (MOUSEEVENTF_MOVE deltas, not SetCursorPos
# jumps). Grabs the mirrored Finder window by its title bar and throws it
# around at ~120 moves/second for twelve seconds.
#
# Run inside the interactive session (the scheduled task OynaAbuse does this):
#   powershell -NoProfile -ExecutionPolicy Bypass -File scripts\abuse-drag.ps1

Add-Type @"
using System;
using System.Runtime.InteropServices;
using System.Text;
public class AbuseWin {
    [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr h);
    [DllImport("user32.dll")] public static extern bool SetCursorPos(int x, int y);
    [DllImport("user32.dll")] public static extern void mouse_event(uint flags, int dx, int dy, uint data, UIntPtr extra);
    [DllImport("user32.dll")] public static extern bool GetClientRect(IntPtr h, out RECT rect);
    [DllImport("user32.dll")] public static extern bool ClientToScreen(IntPtr h, ref POINT point);
    public delegate bool EnumWindowsProc(IntPtr hWnd, IntPtr lParam);
    [DllImport("user32.dll")] public static extern bool EnumWindows(EnumWindowsProc lpEnumFunc, IntPtr lParam);
    [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr hWnd, out uint processId);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern int GetWindowText(IntPtr hWnd, StringBuilder text, int count);
    [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr hWnd);

    [StructLayout(LayoutKind.Sequential)] public struct RECT { public int Left, Top, Right, Bottom; }
    [StructLayout(LayoutKind.Sequential)] public struct POINT { public int X, Y; }

    public static IntPtr FindSessionWindow(uint pid) {
        IntPtr sessionHwnd = IntPtr.Zero;
        IntPtr fallbackHwnd = IntPtr.Zero;
        EnumWindows((h, l) => {
            uint p;
            GetWindowThreadProcessId(h, out p);
            if (p == pid && IsWindowVisible(h)) {
                var sb = new StringBuilder(512);
                GetWindowText(h, sb, sb.Capacity);
                string title = sb.ToString();
                if (title.StartsWith("Oyna - ")) {
                    sessionHwnd = h;
                    return false;
                }
                if (title == "Oyna") {
                    fallbackHwnd = h;
                }
            }
            return true;
        }, IntPtr.Zero);
        return sessionHwnd != IntPtr.Zero ? sessionHwnd : fallbackHwnd;
    }
}
"@

$ErrorActionPreference = "Stop"
$logPath = "D:\projects\rust\oyna\abuse.log"
function Write-Log([string]$message) {
    Add-Content -Path $logPath -Value ("{0:HH:mm:ss.fff} {1}" -f (Get-Date), $message)
}

$LeftDown = 0x0002
$LeftUp = 0x0004
$Move = 0x0001
$Absolute = 0x8000

$proc = Get-Process Oyna.WinUI -ErrorAction Stop | Select-Object -First 1
$hwnd = [AbuseWin]::FindSessionWindow($proc.Id)
if ($hwnd -eq [IntPtr]::Zero) { throw "Oyna.WinUI has no visible window" }
[void][AbuseWin]::SetForegroundWindow($hwnd)
Start-Sleep -Milliseconds 400

$rect = New-Object AbuseWin+RECT
[void][AbuseWin]::GetClientRect($hwnd, [ref]$rect)
$origin = New-Object AbuseWin+POINT
[void][AbuseWin]::ClientToScreen($hwnd, [ref]$origin)

$header = 36
$scaleX = $rect.Right / 2560.0
$scaleY = ($rect.Bottom - $header) / 1440.0

function Map-Point([double]$x, [double]$y) {
    return @(($origin.X + [int]($x * $scaleX)), ($origin.Y + $header + [int]($y * $scaleY)))
}

# Park the pointer on the Finder title bar first, then press.
$grab = Map-Point 600 414
[void][AbuseWin]::SetCursorPos($grab[0], $grab[1])
Start-Sleep -Milliseconds 250
[AbuseWin]::mouse_event($LeftDown, 0, 0, 0, [UIntPtr]::Zero)
Write-Log ("grab={0},{1} client={2}x{3} origin={4},{5}" -f $grab[0], $grab[1], $rect.Right, $rect.Bottom, $origin.X, $origin.Y)

$deadline = (Get-Date).AddSeconds(12)
$targets = @(
    (Map-Point 1300 900),
    (Map-Point 400 450),
    (Map-Point 1500 1100),
    (Map-Point 350 450)
)
$index = 0
$x = $grab[0]
$y = $grab[1]
while ((Get-Date) -lt $deadline) {
    $to = $targets[$index % $targets.Count]
    $index++
    $steps = 40
    for ($step = 1; $step -le $steps; $step++) {
        $nx = $grab[0] + [int](($to[0] - $grab[0]) * $step / $steps)
        $ny = $grab[1] + [int](($to[1] - $grab[1]) * $step / $steps)
        [AbuseWin]::mouse_event($Move, $nx - $x, $ny - $y, 0, [UIntPtr]::Zero)
        $x = $nx
        $y = $ny
        Start-Sleep -Milliseconds 8
    }
    $grab = $to
}

[AbuseWin]::mouse_event($LeftUp, 0, 0, 0, [UIntPtr]::Zero)
Write-Log "abuse drag finished"
