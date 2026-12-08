// Raw mouse capture for the WinUI session window (Phase 3 plan 07 M2).
//
// The absolute path sends where the cursor is; a game that aims with the mouse
// needs how far it moved, with no pointer acceleration added. Windows applies
// acceleration to `WM_MOUSEMOVE` and to `GetCursorPos`, but not to `WM_INPUT`:
// raw reports are the device's own counts. That is why this file exists rather
// than reusing the presenter's `WM_MOUSEMOVE` recentring, which is what the
// Tauri shell still does.
//
// The window is subclassed to see `WM_INPUT`, because WinUI 3 gives no other
// hook. Everything here is Windows-only; the arithmetic lives in `RawMouse`,
// which the test project compiles on any machine.

using System.Runtime.InteropServices;

namespace Oyna.WinUI.Input;

/// Captures raw mouse motion for one window and reports it as deltas.
internal sealed class RawMouseInput : IDisposable
{
    private const uint WmInput = 0x00FF;
    private const uint WmSetCursor = 0x0020;
    private const uint WmKillFocus = 0x0008;
    private const uint WmActivateApp = 0x001C;
    private const uint RidInput = 0x10000003;
    private const uint RimTypeMouse = 0;
    private const ushort MouseMoveAbsolute = 0x0001;
    private const ushort HidUsagePageGeneric = 0x01;
    private const ushort HidUsageMouse = 0x02;

    private readonly IntPtr _hwnd;
    private readonly Action _onMotion;
    private readonly Action _onReleased;
    private readonly RawMouse _accumulator = new();
    private readonly WndProc _proc;
    private IntPtr _previousProc;
    private bool _subclassed;
    private bool _locked;
    private bool _absoluteSeen;
    private int _lastAbsoluteX;
    private int _lastAbsoluteY;

    /// <param name="hwnd">The session window.</param>
    /// <param name="onMotion">Called on the UI thread when motion is waiting.</param>
    /// <param name="onReleased">
    /// Called when the lock ended without the window asking: focus loss, or the
    /// window being destroyed. The window uses it to put its own state back.
    /// </param>
    internal RawMouseInput(IntPtr hwnd, Action onMotion, Action onReleased)
    {
        _hwnd = hwnd;
        _onMotion = onMotion;
        _onReleased = onReleased;
        // Held in a field so the delegate outlives the call: user32 keeps the
        // pointer, and a collected delegate would be a call into freed memory.
        _proc = HandleMessage;
        // `SetWindowLongPtr` rather than comctl32's `SetWindowSubclass`: the
        // latter only exists in comctl32 v6, which this app's manifest does not
        // request, and a missing entry point would be a crash on the first
        // click rather than a missing feature.
        _previousProc = SetWindowLongPtrW(_hwnd, GwlWndProc, Marshal.GetFunctionPointerForDelegate(_proc));
        _subclassed = _previousProc != IntPtr.Zero;
        if (!_subclassed)
        {
            Log.Write("input", $"raw input unavailable: SetWindowLongPtr failed ({Marshal.GetLastWin32Error()})");
        }
    }

    /// True while the mouse is captured.
    internal bool IsLocked => _locked;

    /// True while motion is waiting to be sent.
    internal bool HasPending => _accumulator.HasPending;

    /// Takes the next delta to send, or false when nothing is waiting.
    internal bool TryTake(out short dx, out short dy) => _accumulator.TryTake(out dx, out dy);

    /// Captures the mouse: raw reports start arriving and the cursor is clipped
    /// to the window and hidden.
    internal bool Lock()
    {
        if (_locked)
        {
            return true;
        }
        if (!_subclassed)
        {
            return false;
        }
        if (!Register(true))
        {
            return false;
        }
        _locked = true;
        _accumulator.Clear();
        _absoluteSeen = false;
        ClipToWindow();
        // The cursor is hidden in WM_SETCURSOR rather than with ShowCursor: the
        // latter is a process-wide counter, and a counter that gets out of step
        // leaves the person with no cursor anywhere.
        SetCursor(IntPtr.Zero);
        Log.Write("input", "mouse captured");
        return true;
    }

    /// Releases the mouse and the cursor.
    internal void Release()
    {
        if (!_locked)
        {
            return;
        }
        _locked = false;
        _accumulator.Clear();
        Register(false);
        // An empty clip rectangle releases the clip; leaving it set would trap
        // the cursor in a window the person may have moved on from.
        ClipCursor(IntPtr.Zero);
        Log.Write("input", "mouse released");
    }

    public void Dispose()
    {
        Release();
        if (_subclassed)
        {
            _subclassed = false;
            _ = SetWindowLongPtrW(_hwnd, GwlWndProc, _previousProc);
        }
    }

    private bool Register(bool capture)
    {
        var device = new RawInputDevice
        {
            UsagePage = HidUsagePageGeneric,
            Usage = HidUsageMouse,
            // No RIDEV_INPUTSINK: raw reports are only wanted while this window
            // is the one being used, and a background window that kept reading
            // the mouse would be a bug.
            Flags = capture ? 0u : RawInputRemove,
            Target = capture ? _hwnd : IntPtr.Zero,
        };
        var devices = new[] { device };
        var ok = RegisterRawInputDevices(devices, 1, (uint)Marshal.SizeOf<RawInputDevice>());
        if (!ok)
        {
            Log.Write("input", $"RegisterRawInputDevices({capture}) failed ({Marshal.GetLastWin32Error()})");
        }
        return ok;
    }

    private IntPtr HandleMessage(IntPtr hwnd, uint message, IntPtr wparam, IntPtr lparam)
    {
        switch (message)
        {
            case WmInput:
                ReadRawInput(lparam);
                return IntPtr.Zero;
            case WmSetCursor:
                if (_locked)
                {
                    SetCursor(IntPtr.Zero);
                    return 1;
                }
                break;
            case WmKillFocus:
            case WmActivateApp:
                // Losing the foreground must release the clip: a cursor trapped
                // in a window the person has left is the worst failure here.
                if (_locked && (message == WmKillFocus || wparam == IntPtr.Zero))
                {
                    Release();
                    _onReleased();
                }
                break;
            default:
                break;
        }
        return CallWindowProcW(_previousProc, hwnd, message, wparam, lparam);
    }

    private unsafe void ReadRawInput(IntPtr lparam)
    {
        if (!_locked)
        {
            return;
        }
        // One RAWMOUSE is 24 bytes and the header 24, so a 64-byte buffer holds
        // any mouse report with space to spare.
        var buffer = stackalloc byte[64];
        var size = 64u;
        var read = GetRawInputData(lparam, RidInput, (IntPtr)buffer, ref size, (uint)RawInputHeaderSize);
        if (read == uint.MaxValue || read < (uint)(RawInputHeaderSize + RawMouseSize))
        {
            return;
        }
        var header = (RawInputHeader*)buffer;
        if (header->Type != RimTypeMouse)
        {
            return;
        }
        var mouse = (RawMouseReport*)(buffer + RawInputHeaderSize);
        int dx;
        int dy;
        if ((mouse->Flags & MouseMoveAbsolute) != 0)
        {
            // A remote-desktop or virtual mouse reports absolute positions in
            // 0..65535 across the virtual desktop. Diffing them recovers the
            // motion; the first report has nothing to diff against.
            if (!_absoluteSeen)
            {
                _absoluteSeen = true;
                _lastAbsoluteX = mouse->LastX;
                _lastAbsoluteY = mouse->LastY;
                return;
            }
            dx = mouse->LastX - _lastAbsoluteX;
            dy = mouse->LastY - _lastAbsoluteY;
            _lastAbsoluteX = mouse->LastX;
            _lastAbsoluteY = mouse->LastY;
        }
        else
        {
            dx = mouse->LastX;
            dy = mouse->LastY;
        }
        if (dx == 0 && dy == 0)
        {
            return;
        }
        _accumulator.Add(dx, dy);
        _onMotion();
    }

    private void ClipToWindow()
    {
        if (!GetClientRect(_hwnd, out var client))
        {
            return;
        }
        var topLeft = new Point { X = client.Left, Y = client.Top };
        var bottomRight = new Point { X = client.Right, Y = client.Bottom };
        if (!ClientToScreen(_hwnd, ref topLeft) || !ClientToScreen(_hwnd, ref bottomRight))
        {
            return;
        }
        var clip = new Rect
        {
            Left = topLeft.X,
            Top = topLeft.Y,
            Right = bottomRight.X,
            Bottom = bottomRight.Y,
        };
        if (!ClipCursor(ref clip))
        {
            Log.Write("input", $"ClipCursor failed ({Marshal.GetLastWin32Error()})");
        }
    }

    private const uint RawInputRemove = 0x00000001;
    private const int GwlWndProc = -4;
    private static readonly int RawInputHeaderSize = Marshal.SizeOf<RawInputHeader>();
    private static readonly int RawMouseSize = Marshal.SizeOf<RawMouseReport>();

    private delegate IntPtr WndProc(IntPtr hwnd, uint message, IntPtr wparam, IntPtr lparam);

    [StructLayout(LayoutKind.Sequential)]
    private struct RawInputDevice
    {
        public ushort UsagePage;
        public ushort Usage;
        public uint Flags;
        public IntPtr Target;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct RawInputHeader
    {
        public uint Type;
        public uint Size;
        public IntPtr Device;
        public IntPtr WParam;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct RawMouseReport
    {
        public ushort Flags;
        public ushort ButtonFlags;
        public ushort ButtonData;
        public uint RawButtons;
        public int LastX;
        public int LastY;
        public uint ExtraInformation;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct Point
    {
        public int X;
        public int Y;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct Rect
    {
        public int Left;
        public int Top;
        public int Right;
        public int Bottom;
    }

    [DllImport("user32.dll", SetLastError = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool RegisterRawInputDevices(
        [In] RawInputDevice[] devices,
        uint count,
        uint size);

    [DllImport("user32.dll", SetLastError = true)]
    private static extern uint GetRawInputData(
        IntPtr rawInput,
        uint command,
        IntPtr data,
        ref uint size,
        uint headerSize);

    [DllImport("user32.dll", SetLastError = true, EntryPoint = "SetWindowLongPtrW")]
    private static extern IntPtr SetWindowLongPtrW(IntPtr hwnd, int index, IntPtr value);

    [DllImport("user32.dll", EntryPoint = "CallWindowProcW")]
    private static extern IntPtr CallWindowProcW(IntPtr previous, IntPtr hwnd, uint message, IntPtr wparam, IntPtr lparam);

    [DllImport("user32.dll", SetLastError = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool ClipCursor(ref Rect rect);

    [DllImport("user32.dll", SetLastError = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool ClipCursor(IntPtr none);

    [DllImport("user32.dll")]
    private static extern IntPtr SetCursor(IntPtr cursor);

    [DllImport("user32.dll", SetLastError = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool GetClientRect(IntPtr hwnd, out Rect rect);

    [DllImport("user32.dll", SetLastError = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool ClientToScreen(IntPtr hwnd, ref Point point);
}
