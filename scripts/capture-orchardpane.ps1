Add-Type -ReferencedAssemblies "System.Drawing" @"
using System;
using System.Drawing;
using System.Drawing.Imaging;
using System.Runtime.InteropServices;
using System.Text;
using System.Threading;

public class DesktopWindowCapture {
    public delegate bool EnumWindowsProc(IntPtr hWnd, IntPtr lParam);
    [DllImport("user32.dll")]
    public static extern bool EnumWindows(EnumWindowsProc enumProc, IntPtr lParam);
    [DllImport("user32.dll")]
    public static extern uint GetWindowThreadProcessId(IntPtr hWnd, out uint lpdwProcessId);
    [DllImport("user32.dll")]
    public static extern int GetWindowText(IntPtr hWnd, StringBuilder lpString, int nMaxCount);
    [DllImport("user32.dll")]
    public static extern bool IsWindowVisible(IntPtr hWnd);
    [DllImport("user32.dll")]
    public static extern bool GetWindowRect(IntPtr hWnd, out RECT lpRect);
    [DllImport("user32.dll", SetLastError = true)]
    public static extern IntPtr OpenDesktop(string lpszDesktop, uint dwFlags, bool fInherit, uint dwDesiredAccess);
    [DllImport("user32.dll", SetLastError = true)]
    public static extern bool SetThreadDesktop(IntPtr hDesktop);
    [DllImport("user32.dll", SetLastError = true)]
    public static extern bool CloseDesktop(IntPtr hDesktop);

    [StructLayout(LayoutKind.Sequential)]
    public struct RECT {
        public int Left;
        public int Top;
        public int Right;
        public int Bottom;
    }

    public static bool CaptureWindow(string savePath) {
        bool captured = false;
        var t = new Thread(() => {
            IntPtr hDesk = OpenDesktop("Default", 0, false, 0x01FF);
            if (hDesk == IntPtr.Zero) return;
            SetThreadDesktop(hDesk);

            IntPtr foundHwnd = IntPtr.Zero;
            EnumWindows((hwnd, lParam) => {
                var sb = new StringBuilder(256);
                GetWindowText(hwnd, sb, 256);
                string title = sb.ToString();
                if (title.Contains("OrchardPane") && IsWindowVisible(hwnd)) {
                    foundHwnd = hwnd;
                    return false;
                }
                return true;
            }, IntPtr.Zero);

            if (foundHwnd != IntPtr.Zero) {
                RECT r;
                GetWindowRect(foundHwnd, out r);
                int w = r.Right - r.Left;
                int h = r.Bottom - r.Top;
                if (w > 0 && h > 0) {
                    using (var bmp = new Bitmap(w, h, PixelFormat.Format32bppArgb)) {
                        using (var g = Graphics.FromImage(bmp)) {
                            g.CopyFromScreen(r.Left, r.Top, 0, 0, new Size(w, h), CopyPixelOperation.SourceCopy);
                        }
                        bmp.Save(savePath, ImageFormat.Png);
                        captured = true;
                    }
                }
            }

            CloseDesktop(hDesk);
        });
        t.Start();
        t.Join();
        return captured;
    }
}
"@

$dest = $args[0]
if (-not $dest) {
    $dest = "C:\Users\abdul\.gemini\antigravity-cli\brain\9fd74c70-f07b-4936-8759-9613eaa1cda7\orchardpane_window_i18n.png"
}

$ok = [DesktopWindowCapture]::CaptureWindow($dest)
Write-Output "Capture success: $ok to $dest"
