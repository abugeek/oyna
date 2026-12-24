using System.Runtime.InteropServices;
using Microsoft.UI.Xaml.Controls;
using WinRT;

namespace Oyna.WinUI;

/// <summary>
/// Hands a native swap chain to a WinUI <see cref="SwapChainPanel"/>. This is
/// the WinUI 3 interface (microsoft.ui.xaml.media.dxinterop.h), not the UWP
/// Windows.UI.Xaml.Media one (F92F19D2…).
/// </summary>
[ComImport]
[Guid("63AAD0B8-7C24-40FF-85A8-640D944CC325")]
[InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
internal interface ISwapChainPanelNative
{
    [PreserveSig]
    int SetSwapChain(IntPtr swapChain);
}

internal static class PanelSwapChain
{
    /// <summary>The panel's native side, or null when it can't be reached; the log says why.</summary>
    internal static ISwapChainPanelNative? Of(SwapChainPanel panel)
    {
        try
        {
            var unknown = ((IWinRTObject)panel).NativeObject.ThisPtr;
            var iid = typeof(ISwapChainPanelNative).GUID;
            var hr = Marshal.QueryInterface(unknown, ref iid, out var pointer);
            if (hr != 0 || pointer == IntPtr.Zero)
            {
                Log.Write("presenter", $"SwapChainPanel QueryInterface failed: 0x{hr:X8}");
                return null;
            }
            try
            {
                return (ISwapChainPanelNative)Marshal.GetObjectForIUnknown(pointer);
            }
            finally
            {
                _ = Marshal.Release(pointer);
            }
        }
        catch (Exception error)
        {
            Log.Write("presenter", $"SwapChainPanel interop failed: {error.Message}");
            return null;
        }
    }
}
