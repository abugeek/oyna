using System.Runtime.InteropServices;

namespace Oyna.WinUI;

/// <summary>A message box for failures that happen before a window exists.</summary>
internal static class Fatal
{
    private const uint MBIconError = 0x00000010;
    private const uint MBSetForeground = 0x00010000;

    [DllImport("user32.dll", CharSet = CharSet.Unicode, CallingConvention = CallingConvention.Winapi)]
    private static extern int MessageBoxW(IntPtr owner, string text, string caption, uint type);

    internal static void Show(string message)
    {
        Log.Write("fatal", message.ReplaceLineEndings(" "));
        _ = MessageBoxW(IntPtr.Zero, message, "Oyna", MBIconError | MBSetForeground);
    }
}
