using Microsoft.UI.Xaml;
using System.Runtime.InteropServices;

namespace Oyna.WinUI;

// A non-activating, click-through popup. The color key removes the black canvas.
internal sealed class DesktopMarks
{
    private readonly DispatcherTimer _timer = new() { Interval = TimeSpan.FromMilliseconds(32) };
    private readonly List<(int X, int Y, bool Begin)> _points = [];
    private IntPtr _window;
    private ulong _owner;
    private long _last;
    private int _width, _height;

    internal DesktopMarks() => _timer.Tick += (_, _) => Tick();

    internal void Enable(bool on)
    {
        Native.oyna_enable_marks(on ? (byte)1 : (byte)0);
        if (on) _timer.Start();
        else { _timer.Stop(); Clear(); }
    }

    internal void Close() => Enable(false);

    private void Clear()
    {
        if (_window != IntPtr.Zero) DestroyWindow(_window);
        _window = IntPtr.Zero;
        _points.Clear();
        _owner = 0;
    }

    private void Tick()
    {
        var now = Environment.TickCount64;
        if (_window != IntPtr.Zero && (now - _last > 2400 || _width != GetSystemMetrics(0) || _height != GetSystemMetrics(1))) Clear();
        for (int n = 0; n < 64; n++)
        {
            ulong mark = Native.oyna_take_mark();
            if (mark == 0) break;
            if (((mark >> 40) & 255) != 0) continue;
            var kind = (byte)(mark >> 32);
            var owner = mark >> 48;
            if (kind == 35) { if (owner == _owner) Clear(); continue; }
            if (kind == 33 && _owner != owner) Clear();
            if (kind != 33 && (owner != _owner || _points.Count == 0)) continue;
            if (_window == IntPtr.Zero)
            {
                _width = GetSystemMetrics(0);
                _height = GetSystemMetrics(1);
                // WS_EX_LAYERED | TRANSPARENT | TOPMOST | TOOLWINDOW | NOACTIVATE
                _window = CreateWindowExW(0x080800A8, "STATIC", "", 0x80000004, 0, 0, _width, _height,
                    IntPtr.Zero, IntPtr.Zero, IntPtr.Zero, IntPtr.Zero);
                if (_window == IntPtr.Zero) return;
                if (!SetLayeredWindowAttributes(_window, 0, 255, 1)) { Clear(); return; }
                ShowWindow(_window, 4);
            }
            _owner = owner;
            _last = now;
            if (_points.Count < 512) _points.Add(((int)((mark >> 16) & 65535) * _width / 65535,
                (int)(mark & 65535) * _height / 65535, kind == 33));
        }
        if (_window == IntPtr.Zero) return;
        SetLayeredWindowAttributes(_window, 0, (byte)Math.Clamp((2400 - (now - _last)) * 255 / 600, 0, 255), 3);
        var dc = GetDC(_window);
        if (dc == IntPtr.Zero) return;
        var pen = CreatePen(0, 6, 0x004568ff);
        var old = SelectObject(dc, pen);
        foreach (var (x, y, start) in _points)
        {
            if (start) MoveToEx(dc, x - 1, y, IntPtr.Zero);
            LineTo(dc, x, y);
        }
        SelectObject(dc, old);
        DeleteObject(pen);
        ReleaseDC(_window, dc);
    }

    [DllImport("user32.dll", CharSet = CharSet.Unicode, ExactSpelling = true)]
    private static extern IntPtr CreateWindowExW(uint ex, string cls, string name, uint style, int x, int y, int w, int h, IntPtr parent, IntPtr menu, IntPtr instance, IntPtr param);
    [DllImport("user32.dll")] private static extern int GetSystemMetrics(int index);
    [DllImport("user32.dll")] private static extern bool DestroyWindow(IntPtr window);
    [DllImport("user32.dll")] private static extern bool ShowWindow(IntPtr window, int show);
    [DllImport("user32.dll")] private static extern bool SetLayeredWindowAttributes(IntPtr window, uint color, byte alpha, uint flags);
    [DllImport("user32.dll")] private static extern IntPtr GetDC(IntPtr window);
    [DllImport("user32.dll")] private static extern int ReleaseDC(IntPtr window, IntPtr dc);
    [DllImport("gdi32.dll")] private static extern IntPtr CreatePen(int style, int width, uint color);
    [DllImport("gdi32.dll")] private static extern IntPtr SelectObject(IntPtr dc, IntPtr obj);
    [DllImport("gdi32.dll")] private static extern bool DeleteObject(IntPtr obj);
    [DllImport("gdi32.dll")] private static extern bool MoveToEx(IntPtr dc, int x, int y, IntPtr old);
    [DllImport("gdi32.dll")] private static extern bool LineTo(IntPtr dc, int x, int y);
}
