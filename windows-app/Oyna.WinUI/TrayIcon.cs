using System.Runtime.CompilerServices;
using System.Runtime.InteropServices;

namespace Oyna.WinUI;

/// <summary>
/// A tray icon with a Win32 popup menu. WinUI 3 has no tray API; the message
/// window below is the smallest thing that behaves like the Mac menu-bar item.
/// </summary>
internal static unsafe class TrayIcon
{
    private const uint WMApp = 0x8000;
    private const uint WMTray = WMApp + 1;
    private const uint WMCommand = 0x0111;
    private const uint WMLButtonUp = 0x0202;
    private const uint WMRButtonUp = 0x0205;
    private const uint WMLButtonDblClk = 0x0203;

    private const uint NIMAdd = 0;
    private const uint NIMModify = 1;
    private const uint NIMDelete = 2;
    private const uint NIMSetVersion = 4;
    private const uint NIFMessage = 0x1;
    private const uint NIFIcon = 0x2;
    private const uint NIFTip = 0x4;
    private const uint NIFShowTip = 0x80;

    private const uint MFString = 0x0;
    private const uint MFSeparator = 0x800;
    private const uint TPMRightButton = 0x2;
    private const uint TPMBottomAlign = 0x20;
    private const uint TPMLeftAlign = 0x0;

    private const int IDIOpen = 1;
    private const int IDIQuit = 2;
    private const int IDIPause = 3;
    private const int IDICast = 4;

    private static TrayIconState? _state;

    internal static void Install(
        Action open,
        Action quit,
        Action? togglePause = null,
        Action? cast = null,
        Func<bool>? isPaused = null,
        Func<string?>? getRememberedRoom = null)
    {
        _state = new TrayIconState(open, quit, togglePause, cast, isPaused, getRememberedRoom);
    }

    internal static void Uninstall()
    {
        _state?.Dispose();
        _state = null;
    }

    private sealed class TrayIconState : IDisposable
    {
        private readonly Action _open;
        private readonly Action _quit;
        private readonly Action? _togglePause;
        private readonly Action? _cast;
        private readonly Func<bool>? _isPaused;
        private readonly Func<string?>? _getRememberedRoom;
        private readonly IntPtr _instance;
        private readonly string _className = $"OynaTray_{Environment.ProcessId}";
        private IntPtr _window;
        private IntPtr _icon;
        private bool _ownsIcon;
        private bool _added;

        internal TrayIconState(
            Action open,
            Action quit,
            Action? togglePause,
            Action? cast,
            Func<bool>? isPaused,
            Func<string?>? getRememberedRoom)
        {
            _open = open;
            _quit = quit;
            _togglePause = togglePause;
            _cast = cast;
            _isPaused = isPaused;
            _getRememberedRoom = getRememberedRoom;
            _instance = GetModuleHandleW(null);
            Register();
            CreateMessageWindow();
            LoadIcon();
            AddIcon();
        }

        private void Register()
        {
            var windowClass = new WNDCLASSEXW
            {
                cbSize = (uint)Marshal.SizeOf<WNDCLASSEXW>(),
                style = 0,
                lpfnWndProc = (IntPtr)(delegate* unmanaged[Stdcall]<IntPtr, uint, IntPtr, IntPtr, IntPtr>)&WindowProc,
                hInstance = _instance,
                lpszClassName = _className,
            };
            var atom = RegisterClassExW(ref windowClass);
            if (atom == 0)
            {
                var error = Marshal.GetLastWin32Error();
                if (error != 1410 /* ERROR_CLASS_ALREADY_EXISTS */)
                {
                    Log.Write("tray", $"RegisterClassExW failed: {error}");
                }
            }
        }

        private void CreateMessageWindow()
        {
            _window = CreateWindowExW(
                0,
                _className,
                "Oyna",
                0,
                0,
                0,
                0,
                0,
                IntPtr.Zero,
                IntPtr.Zero,
                _instance,
                IntPtr.Zero);
            if (_window == IntPtr.Zero)
            {
                Log.Write("tray", $"CreateWindowExW failed: {Marshal.GetLastWin32Error()}");
            }
        }

        private void LoadIcon()
        {
            // The executable embeds the Oyna icon (ApplicationIcon in the
            // csproj); take its small size, which the .ico draws on the pixel
            // grid for 16-32 px. The stock icon is only a fallback.
            var path = Environment.ProcessPath;
            if (path is not null)
            {
                IntPtr small = IntPtr.Zero;
                var count = ExtractIconExW(path, 0, IntPtr.Zero, ref small, 1);
                if (count > 0 && small != IntPtr.Zero)
                {
                    _icon = small;
                    _ownsIcon = true;
                    return;
                }
                Log.Write("tray", $"ExtractIconExW found no icon in {path}");
            }
            _icon = LoadIconW(IntPtr.Zero, (IntPtr)32512 /* IDI_APPLICATION */);
            if (_icon == IntPtr.Zero)
            {
                Log.Write("tray", $"LoadIconW failed: {Marshal.GetLastWin32Error()}");
            }
        }

        private void AddIcon()
        {
            if (_window == IntPtr.Zero || _icon == IntPtr.Zero)
            {
                return;
            }
            var data = CreateData();
            _added = ShellNotifyIconW(NIMAdd, ref data);
            if (!_added)
            {
                Log.Write("tray", $"Shell_NotifyIconW(NIM_ADD) failed: {Marshal.GetLastWin32Error()}");
                return;
            }
            var version = CreateData();
            version.uTimeoutOrVersion = 4;
            _ = ShellNotifyIconW(NIMSetVersion, ref version);
        }

        private NOTIFYICONDATAW CreateData()
        {
            return new NOTIFYICONDATAW
            {
                cbSize = (uint)Marshal.SizeOf<NOTIFYICONDATAW>(),
                hWnd = _window,
                uID = 1,
                uFlags = NIFMessage | NIFIcon | NIFTip | NIFShowTip,
                uCallbackMessage = WMTray,
                hIcon = _icon,
                szTip = "Oyna",
                szInfo = string.Empty,
                szInfoTitle = string.Empty,
            };
        }

        internal void HandleMessage(IntPtr hwnd, uint message, IntPtr wParam, IntPtr lParam)
        {
            if (message == WMTray)
            {
                var notification = (uint)(lParam.ToInt64() & 0xFFFF);
                switch (notification)
                {
                    case WMLButtonUp:
                    case WMLButtonDblClk:
                        _open();
                        break;
                    case WMRButtonUp:
                        ShowMenu(hwnd);
                        break;
                    default:
                        break;
                }
                return;
            }

            if (message == WMCommand)
            {
                switch ((int)(wParam.ToInt64() & 0xFFFF))
                {
                    case IDIOpen:
                        _open();
                        break;
                    case IDIPause:
                        _togglePause?.Invoke();
                        break;
                    case IDICast:
                        _cast?.Invoke();
                        break;
                    case IDIQuit:
                        _quit();
                        break;
                    default:
                        break;
                }
            }
        }

        private void ShowMenu(IntPtr hwnd)
        {
            var menu = CreatePopupMenu();
            if (menu == IntPtr.Zero)
            {
                return;
            }
            try
            {
                var rememberedRoom = _getRememberedRoom?.Invoke();
                if (!string.IsNullOrEmpty(rememberedRoom))
                {
                    // Phase 2 D3: Top item is one-click recast to remembered room.
                    _ = AppendMenuW(menu, MFString, IDICast, $"Cast to {rememberedRoom}");
                    _ = AppendMenuW(menu, MFSeparator, 0, null);
                }
                _ = AppendMenuW(menu, MFString, IDIOpen, "Open Oyna");
                if (_togglePause is not null)
                {
                    var isPaused = _isPaused?.Invoke() ?? false;
                    _ = AppendMenuW(menu, MFString, IDIPause, isPaused ? "Resume sharing" : "Pause sharing");
                }
                if (string.IsNullOrEmpty(rememberedRoom) && _cast is not null)
                {
                    _ = AppendMenuW(menu, MFString, IDICast, "Cast to Room…");
                }
                _ = AppendMenuW(menu, MFSeparator, 0, null);
                _ = AppendMenuW(menu, MFString, IDIQuit, "Quit Oyna");
                _ = GetCursorPos(out var point);
                _ = SetForegroundWindow(hwnd);
                _ = TrackPopupMenu(
                    menu,
                    TPMRightButton | TPMBottomAlign | TPMLeftAlign,
                    point.X,
                    point.Y,
                    0,
                    hwnd,
                    IntPtr.Zero);
                _ = PostMessageW(hwnd, 0 /* WM_NULL */, IntPtr.Zero, IntPtr.Zero);
            }
            finally
            {
                _ = DestroyMenu(menu);
            }
        }

        public void Dispose()
        {
            if (_added && _window != IntPtr.Zero)
            {
                var data = CreateData();
                _ = ShellNotifyIconW(NIMDelete, ref data);
                _added = false;
            }
            if (_window != IntPtr.Zero)
            {
                _ = DestroyWindow(_window);
                _window = IntPtr.Zero;
            }
            if (_ownsIcon && _icon != IntPtr.Zero)
            {
                if (!DestroyIcon(_icon))
                {
                    Log.Write("tray", $"DestroyIcon failed: {Marshal.GetLastWin32Error()}");
                }
                _icon = IntPtr.Zero;
                _ownsIcon = false;
            }
            _ = UnregisterClassW(_className, _instance);
        }
    }

    [UnmanagedCallersOnly(CallConvs = [typeof(CallConvStdcall)])]
    private static IntPtr WindowProc(IntPtr hwnd, uint message, IntPtr wParam, IntPtr lParam)
    {
        _state?.HandleMessage(hwnd, message, wParam, lParam);
        return DefWindowProcW(hwnd, message, wParam, lParam);
    }

    [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
    private struct WNDCLASSEXW
    {
        public uint cbSize;
        public uint style;
        public IntPtr lpfnWndProc;
        public int cbClsExtra;
        public int cbWndExtra;
        public IntPtr hInstance;
        public IntPtr hIcon;
        public IntPtr hCursor;
        public IntPtr hbrBackground;
        [MarshalAs(UnmanagedType.LPWStr)] public string? lpszMenuName;
        [MarshalAs(UnmanagedType.LPWStr)] public string lpszClassName;
        public IntPtr hIconSm;
    }

    [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
    private struct NOTIFYICONDATAW
    {
        public uint cbSize;
        public IntPtr hWnd;
        public uint uID;
        public uint uFlags;
        public uint uCallbackMessage;
        public IntPtr hIcon;
        [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 128)] public string szTip;
        public uint dwState;
        public uint dwStateMask;
        [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 256)] public string szInfo;
        public uint uTimeoutOrVersion;
        [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 64)] public string szInfoTitle;
        public uint dwInfoFlags;
        public Guid guidItem;
        public IntPtr hBalloonIcon;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct POINT
    {
        public int X;
        public int Y;
    }

    [DllImport("user32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
    private static extern ushort RegisterClassExW(ref WNDCLASSEXW windowClass);

    [DllImport("user32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
    private static extern IntPtr CreateWindowExW(
        uint exStyle,
        string className,
        string windowName,
        uint style,
        int x,
        int y,
        int width,
        int height,
        IntPtr parent,
        IntPtr menu,
        IntPtr instance,
        IntPtr parameter);

    [DllImport("user32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
    private static extern IntPtr DefWindowProcW(IntPtr hwnd, uint message, IntPtr wParam, IntPtr lParam);

    [DllImport("user32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
    private static extern bool DestroyWindow(IntPtr hwnd);

    [DllImport("user32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
    private static extern bool UnregisterClassW(string className, IntPtr instance);

    [DllImport("shell32.dll", EntryPoint = "Shell_NotifyIconW", CharSet = CharSet.Unicode, SetLastError = true)]
    private static extern bool ShellNotifyIconW(uint message, ref NOTIFYICONDATAW data);

    [DllImport("user32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
    private static extern IntPtr LoadIconW(IntPtr instance, IntPtr name);

    [DllImport("shell32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
    private static extern uint ExtractIconExW(string file, int index, IntPtr large, ref IntPtr small, uint count);

    [DllImport("user32.dll", SetLastError = true)]
    private static extern bool DestroyIcon(IntPtr icon);

    [DllImport("user32.dll", SetLastError = true)]
    private static extern IntPtr CreatePopupMenu();

    [DllImport("user32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
    private static extern bool AppendMenuW(IntPtr menu, uint flags, int id, string? item);

    [DllImport("user32.dll", SetLastError = true)]
    private static extern bool TrackPopupMenu(
        IntPtr menu, uint flags, int x, int y, int reserved, IntPtr hwnd, IntPtr rectangle);

    [DllImport("user32.dll", SetLastError = true)]
    private static extern bool DestroyMenu(IntPtr menu);

    [DllImport("user32.dll", SetLastError = true)]
    private static extern bool SetForegroundWindow(IntPtr hwnd);

    [DllImport("user32.dll", SetLastError = true)]
    private static extern bool GetCursorPos(out POINT point);

    [DllImport("user32.dll", SetLastError = true)]
    private static extern bool PostMessageW(IntPtr hwnd, uint message, IntPtr wParam, IntPtr lParam);

    [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
    private static extern IntPtr GetModuleHandleW(string? name);
}
