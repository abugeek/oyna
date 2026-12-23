// Keeps the Windows key, Alt+Tab, Alt+Esc and Ctrl+Esc for the computer on
// screen while a session window has the keyboard.
//
// Windows acts on these before any window sees them, so Win+V opened this
// PC's clipboard history and Alt+Tab switched apps here even mid-session. A
// low-level keyboard hook is the one place they can be taken first. It only
// takes them while `isActive` says the session window is in front; otherwise
// every key goes to Windows as usual. Which keys it takes is decided by
// `SystemKeys`, which the test project checks on any machine.

using System.Runtime.InteropServices;

namespace Oyna.WinUI.Input;

internal sealed class SystemKeyHook : IDisposable
{
    private const int WhKeyboardLl = 13;
    private const int HcAction = 0;
    private const uint WmKeyDown = 0x0100;
    private const uint WmKeyUp = 0x0101;
    private const uint WmSysKeyDown = 0x0104;
    private const uint WmSysKeyUp = 0x0105;
    private const uint LlkhfInjected = 0x10;
    private const uint LlkhfAltDown = 0x20;
    private const int VkControl = 0x11;

    private readonly Func<bool> _isActive;
    private readonly Action<uint, bool> _send;
    private readonly HookProc _proc;
    private readonly HashSet<uint> _held = new();
    private IntPtr _hook;

    /// <param name="isActive">Whether the session window has the keyboard now.</param>
    /// <param name="send">Sends a keysym to the host (on the UI thread).</param>
    internal SystemKeyHook(Func<bool> isActive, Action<uint, bool> send)
    {
        _isActive = isActive;
        _send = send;
        // Held in a field: user32 keeps the pointer for the hook's lifetime.
        _proc = HandleKey;
        _hook = SetWindowsHookExW(WhKeyboardLl, _proc, GetModuleHandleW(null), 0);
        if (_hook == IntPtr.Zero)
        {
            Log.Write("keyboard", $"system key hook unavailable ({Marshal.GetLastWin32Error()})");
        }
    }

    private IntPtr HandleKey(int code, IntPtr message, IntPtr data)
    {
        if (code == HcAction)
        {
            var info = Marshal.PtrToStructure<KbdLlHookStruct>(data);
            var kind = (uint)message.ToInt64();
            var down = kind is WmKeyDown or WmSysKeyDown;
            var up = kind is WmKeyUp or WmSysKeyUp;
            // Keys this app injected (a PC host on the same machine) pass.
            if ((info.Flags & LlkhfInjected) == 0 && (down || up))
            {
                // A key taken on the way down is also taken on the way up, even
                // if the window lost the keyboard in between.
                if (up && _held.Remove(info.VkCode))
                {
                    _send(SystemKeys.Intercept(info.VkCode, true, true), false);
                    return (IntPtr)1;
                }
                if (down && _isActive())
                {
                    var altDown = (info.Flags & LlkhfAltDown) != 0;
                    var controlDown = (GetAsyncKeyState(VkControl) & 0x8000) != 0;
                    var keysym = SystemKeys.Intercept(info.VkCode, altDown, controlDown);
                    if (keysym != 0)
                    {
                        _held.Add(info.VkCode);
                        _send(keysym, true);
                        return (IntPtr)1;
                    }
                }
            }
        }
        return CallNextHookEx(_hook, code, message, data);
    }

    public void Dispose()
    {
        if (_hook != IntPtr.Zero)
        {
            UnhookWindowsHookEx(_hook);
            _hook = IntPtr.Zero;
        }
        _held.Clear();
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct KbdLlHookStruct
    {
        public uint VkCode;
        public uint ScanCode;
        public uint Flags;
        public uint Time;
        public UIntPtr ExtraInfo;
    }

    private delegate IntPtr HookProc(int code, IntPtr message, IntPtr data);

    [DllImport("user32.dll", SetLastError = true)]
    private static extern IntPtr SetWindowsHookExW(int hookId, HookProc proc, IntPtr module, uint threadId);

    [DllImport("user32.dll")]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool UnhookWindowsHookEx(IntPtr hook);

    [DllImport("user32.dll")]
    private static extern IntPtr CallNextHookEx(IntPtr hook, int code, IntPtr message, IntPtr data);

    [DllImport("user32.dll")]
    private static extern short GetAsyncKeyState(int key);

    [DllImport("kernel32.dll", CharSet = CharSet.Unicode)]
    private static extern IntPtr GetModuleHandleW(string? name);
}
