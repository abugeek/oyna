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
    private const uint MFGrayed = 0x1;
    private const uint MFChecked = 0x8;
    private const uint MFSeparator = 0x800;
    private const uint TPMRightButton = 0x2;
    private const uint TPMBottomAlign = 0x20;
    private const uint TPMLeftAlign = 0x0;

    private const int IDIOpen = 1;
    private const int IDIQuit = 2;
    private const int IDIPause = 3;
    private const int IDISettings = 4;
    private const int IDIShare = 5;
    private const int IDIStop = 6;
    /// My Devices take the ids from here up, one per name.
    private const int IDIDeviceFirst = 100;
    private const int MaxDevices = 8;

    private static TrayIconState? _state;

    internal static void Install(
        Action open,
        Action quit,
        Action settings,
        Action toggleSharing,
        Func<string?> watching,
        Action togglePause,
        Func<bool> isPaused,
        Func<IReadOnlyList<string>> myDevices,
        Action<string> openDevice)
    {
        _state = new TrayIconState(
            open, quit, settings, toggleSharing, watching, togglePause, isPaused, myDevices, openDevice);
    }

    internal static void Uninstall()
    {
        _state?.Dispose();
        _state = null;
    }

    internal static void SetSharing(bool sharing, bool paused = false)
    {
        _state?.SetSharing(sharing, paused);
    }

    private sealed class TrayIconState : IDisposable
    {
        private readonly Action _open;
        private readonly Action _quit;
        private readonly Action _settings;
        private readonly Action _toggleSharing;
        private readonly Func<string?> _watching;
        private readonly Action _togglePause;
        private readonly Func<bool> _isPaused;
        private readonly Func<IReadOnlyList<string>> _myDevices;
        private readonly Action<string> _openDevice;
        /// The names the open menu listed, so a click maps back to one.
        private IReadOnlyList<string> _shownDevices = [];
        private readonly IntPtr _instance;
        private readonly string _className = $"OynaTray_{Environment.ProcessId}";
        private IntPtr _window;
        private IntPtr _icon;
        private IntPtr _dimmedIcon;
        private bool _ownsIcon;
        private bool _sharing;
        private bool _paused;
        private bool _added;

        internal TrayIconState(
            Action open,
            Action quit,
            Action settings,
            Action toggleSharing,
            Func<string?> watching,
            Action togglePause,
            Func<bool> isPaused,
            Func<IReadOnlyList<string>> myDevices,
            Action<string> openDevice)
        {
            _open = open;
            _quit = quit;
            _settings = settings;
            _toggleSharing = toggleSharing;
            _watching = watching;
            _togglePause = togglePause;
            _isPaused = isPaused;
            _myDevices = myDevices;
            _openDevice = openDevice;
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
                    _dimmedIcon = CreateDimmedIcon(_icon);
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

        internal void SetSharing(bool sharing, bool paused)
        {
            if (_sharing == sharing && _paused == paused)
            {
                return;
            }
            _sharing = sharing;
            _paused = paused;
            if (!_added || _window == IntPtr.Zero)
            {
                return;
            }
            var data = CreateData();
            _ = ShellNotifyIconW(NIMModify, ref data);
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
            var activeIcon = _sharing ? _icon : (_dimmedIcon != IntPtr.Zero ? _dimmedIcon : _icon);
            var tip = _sharing
                ? (_paused ? Strings.Get("tray.paused") : Strings.Get("tray.on"))
                : Strings.Get("tray.off");
            return new NOTIFYICONDATAW
            {
                cbSize = (uint)Marshal.SizeOf<NOTIFYICONDATAW>(),
                hWnd = _window,
                uID = 1,
                uFlags = NIFMessage | NIFIcon | NIFTip | NIFShowTip,
                uCallbackMessage = WMTray,
                hIcon = activeIcon,
                szTip = tip,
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
                var command = (int)(wParam.ToInt64() & 0xFFFF);
                var device = command - IDIDeviceFirst;
                if (device >= 0 && device < _shownDevices.Count)
                {
                    _openDevice(_shownDevices[device]);
                    return;
                }
                switch (command)
                {
                    case IDIOpen:
                        _open();
                        break;
                    case IDIPause:
                        _togglePause();
                        break;
                    case IDISettings:
                        _settings();
                        break;
                    case IDIShare:
                    case IDIStop when _sharing:
                        _toggleSharing();
                        break;
                    case IDIQuit:
                        _quit();
                        break;
                    default:
                        break;
                }
            }
        }

        /// A single & would underline the next letter instead of showing.
        private static string Label(string text) => text.Replace("&", "&&");

        private void ShowMenu(IntPtr hwnd)
        {
            var menu = CreatePopupMenu();
            if (menu == IntPtr.Zero)
            {
                return;
            }
            try
            {
                // The same list as the Mac menu bar (native-experience.md §4).
                _ = AppendMenuW(menu, _sharing ? MFChecked : MFString, IDIShare, Strings.Get("tray.share"));
                var watching = _watching();
                var isPaused = _isPaused();
                if (watching is not null || isPaused)
                {
                    _ = AppendMenuW(menu, MFSeparator, 0, null);
                    if (watching is not null)
                    {
                        _ = AppendMenuW(menu, MFGrayed, 0, Label(watching));
                    }
                    _ = AppendMenuW(
                        menu, MFString, IDIPause, Strings.Get(isPaused ? "banner.resume" : "banner.pause"));
                    _ = AppendMenuW(menu, MFString, IDIStop, Strings.Get("banner.stop"));
                }
                _shownDevices = _myDevices().Take(MaxDevices).ToList();
                if (_shownDevices.Count > 0)
                {
                    _ = AppendMenuW(menu, MFSeparator, 0, null);
                    _ = AppendMenuW(menu, MFGrayed, 0, Strings.Get("devices.my_devices"));
                    for (var i = 0; i < _shownDevices.Count; i++)
                    {
                        _ = AppendMenuW(menu, MFString, IDIDeviceFirst + i, Label(_shownDevices[i]));
                    }
                }
                _ = AppendMenuW(menu, MFSeparator, 0, null);
                _ = AppendMenuW(menu, MFString, IDIOpen, Strings.Get("tray.open"));
                _ = AppendMenuW(menu, MFString, IDISettings, Strings.Get("tray.settings"));
                _ = AppendMenuW(menu, MFSeparator, 0, null);
                _ = AppendMenuW(menu, MFString, IDIQuit, Strings.Get("tray.quit"));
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
            if (_dimmedIcon != IntPtr.Zero)
            {
                _ = DestroyIcon(_dimmedIcon);
                _dimmedIcon = IntPtr.Zero;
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

    private static IntPtr CreateDimmedIcon(IntPtr sourceIcon)
    {
        if (sourceIcon == IntPtr.Zero || !GetIconInfo(sourceIcon, out var info))
        {
            return IntPtr.Zero;
        }
        var dimmedColor = IntPtr.Zero;
        var hdc = GetDC(IntPtr.Zero);
        try
        {
            if (info.hbmColor == IntPtr.Zero ||
                GetObjectW(info.hbmColor, Marshal.SizeOf<BITMAP>(), out var bmp) == 0 ||
                bmp.bmWidth <= 0 || bmp.bmHeight <= 0)
            {
                return IntPtr.Zero;
            }
            var width = bmp.bmWidth;
            var height = bmp.bmHeight;
            var pixels = new byte[width * height * 4];
            var bi = new BITMAPINFOHEADER
            {
                biSize = (uint)Marshal.SizeOf<BITMAPINFOHEADER>(),
                biWidth = width,
                biHeight = -height,
                biPlanes = 1,
                biBitCount = 32,
                biCompression = 0, // BI_RGB
            };
            if (GetDIBits(hdc, info.hbmColor, 0, (uint)height, pixels, ref bi, 0) == 0)
            {
                return IntPtr.Zero;
            }
            for (var i = 0; i < pixels.Length; i += 4)
            {
                var b = pixels[i];
                var g = pixels[i + 1];
                var r = pixels[i + 2];
                var a = pixels[i + 3];
                var gray = (byte)((b * 29 + g * 150 + r * 77) >> 8);
                pixels[i] = gray;
                pixels[i + 1] = gray;
                pixels[i + 2] = gray;
                pixels[i + 3] = (byte)(a * 130 / 255);
            }
            dimmedColor = CreateBitmap(width, height, 1, 32, pixels);
            if (dimmedColor == IntPtr.Zero)
            {
                return IntPtr.Zero;
            }
            var newInfo = new ICONINFO
            {
                fIcon = true,
                xHotspot = info.xHotspot,
                yHotspot = info.yHotspot,
                hbmMask = info.hbmMask,
                hbmColor = dimmedColor,
            };
            return CreateIconIndirect(ref newInfo);
        }
        finally
        {
            if (hdc != IntPtr.Zero) _ = ReleaseDC(IntPtr.Zero, hdc);
            if (dimmedColor != IntPtr.Zero) _ = DeleteObject(dimmedColor);
            if (info.hbmColor != IntPtr.Zero) _ = DeleteObject(info.hbmColor);
            if (info.hbmMask != IntPtr.Zero) _ = DeleteObject(info.hbmMask);
        }
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct ICONINFO
    {
        [MarshalAs(UnmanagedType.Bool)] public bool fIcon;
        public uint xHotspot;
        public uint yHotspot;
        public IntPtr hbmMask;
        public IntPtr hbmColor;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct BITMAP
    {
        public int bmType;
        public int bmWidth;
        public int bmHeight;
        public int bmWidthBytes;
        public ushort bmPlanes;
        public ushort bmBitsPixel;
        public IntPtr bmBits;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct BITMAPINFOHEADER
    {
        public uint biSize;
        public int biWidth;
        public int biHeight;
        public ushort biPlanes;
        public ushort biBitCount;
        public uint biCompression;
        public uint biSizeImage;
        public int biXPelsPerMeter;
        public int biYPelsPerMeter;
        public uint biClrUsed;
        public uint biClrImportant;
    }

    [DllImport("user32.dll", SetLastError = true)]
    private static extern bool GetIconInfo(IntPtr hIcon, out ICONINFO piconinfo);

    [DllImport("user32.dll", SetLastError = true)]
    private static extern IntPtr CreateIconIndirect(ref ICONINFO piconinfo);

    [DllImport("user32.dll", SetLastError = true)]
    private static extern IntPtr GetDC(IntPtr hWnd);

    [DllImport("user32.dll", SetLastError = true)]
    private static extern int ReleaseDC(IntPtr hWnd, IntPtr hDC);

    [DllImport("gdi32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
    private static extern int GetObjectW(IntPtr h, int c, out BITMAP pv);

    [DllImport("gdi32.dll", SetLastError = true)]
    private static extern int GetDIBits(
        IntPtr hdc, IntPtr hbm, uint start, uint cLines, [Out] byte[] lpvBits, ref BITMAPINFOHEADER lpbmi, uint usage);

    [DllImport("gdi32.dll", SetLastError = true)]
    private static extern IntPtr CreateBitmap(int nWidth, int nHeight, uint nPlanes, uint nBitCount, byte[] lpBits);

    [DllImport("gdi32.dll", SetLastError = true)]
    private static extern bool DeleteObject(IntPtr ho);

    [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
    private static extern IntPtr GetModuleHandleW(string? name);
}
