Add-Type -ReferencedAssemblies "System.Drawing" @"
using System;
using System.Drawing;
using System.Drawing.Imaging;
using System.Runtime.InteropServices;
using System.Text;
using System.Threading;
using System.Collections.Generic;

public class OynaWindowCapture {
    public delegate bool EnumWindowsProc(IntPtr hWnd, IntPtr lParam);
    [DllImport("user32.dll")] public static extern bool EnumWindows(EnumWindowsProc enumProc, IntPtr lParam);
    [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr hWnd, out uint lpdwProcessId);
    [DllImport("user32.dll")] public static extern int GetWindowText(IntPtr hWnd, StringBuilder lpString, int nMaxCount);
    [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr hWnd);
    [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr hWnd, out RECT lpRect);
    [DllImport("user32.dll", SetLastError = true)] public static extern IntPtr OpenDesktop(string lpszDesktop, uint dwFlags, bool fInherit, uint dwDesiredAccess);
    [DllImport("user32.dll", SetLastError = true)] public static extern bool SetThreadDesktop(IntPtr hDesktop);
    [DllImport("user32.dll", SetLastError = true)] public static extern bool CloseDesktop(IntPtr hDesktop);

    [StructLayout(LayoutKind.Sequential)]
    public struct RECT {
        public int Left;
        public int Top;
        public int Right;
        public int Bottom;
    }

    public static void CaptureAll(string outputPrefix) {
        var t = new Thread(() => {
            IntPtr hDesk = OpenDesktop("Default", 0, false, 0x01FF);
            if (hDesk == IntPtr.Zero) return;
            SetThreadDesktop(hDesk);

            int idx = 0;
            EnumWindows((hwnd, lParam) => {
                if (!IsWindowVisible(hwnd)) return true;
                var sb = new StringBuilder(256);
                GetWindowText(hwnd, sb, 256);
                string title = sb.ToString();
                if (title.Contains("Oyna") || title.Contains("192.168")) {
                    RECT r;
                    GetWindowRect(hwnd, out r);
                    int w = r.Right - r.Left;
                    int h = r.Bottom - r.Top;
                    if (w > 50 && h > 50) {
                        string sanitized = title.Replace(":", "_").Replace(" ", "_").Replace("-", "_").Replace(".", "_");
                        string path = outputPrefix + "_" + idx + "_" + sanitized + ".png";
                        using (var bmp = new Bitmap(w, h, PixelFormat.Format32bppArgb)) {
                            using (var g = Graphics.FromImage(bmp)) {
                                g.CopyFromScreen(r.Left, r.Top, 0, 0, new Size(w, h), CopyPixelOperation.SourceCopy);
                            }
                            bmp.Save(path, ImageFormat.Png);
                            Console.WriteLine("Captured: " + path + " (" + w + "x" + h + ")");
                        }
                        idx++;
                    }
                }
                return true;
            }, IntPtr.Zero);

            CloseDesktop(hDesk);
        });
        t.Start();
        t.Join();
    }
}
"@

$prefix = $args[0]
if (-not $prefix) { $prefix = Join-Path $env:USERPROFILE "win_oyna" }
[OynaWindowCapture]::CaptureAll($prefix)
