using Microsoft.UI.Windowing;
using Microsoft.UI.Xaml;
using Windows.Graphics;

namespace Oyna.WinUI;

internal static class WindowLayout
{
    // XAML uses logical units, while AppWindow positions and sizes use pixels.
    public static void SetInitialSize(Window window, int widthDip, int heightDip)
    {
        var hwnd = WinRT.Interop.WindowNative.GetWindowHandle(window);
        var dpi = Win32.GetDpiForWindow(hwnd);
        var scale = dpi == 0 ? 1.0 : dpi / 96.0;
        var app = window.AppWindow;
        var area = DisplayArea.GetFromWindowId(app.Id, DisplayAreaFallback.Primary).WorkArea;
        var width = Math.Min(area.Width, (int)Math.Round(widthDip * scale));
        var height = Math.Min(area.Height, (int)Math.Round(heightDip * scale));
        var x = Math.Clamp(app.Position.X, area.X, area.X + area.Width - width);
        var y = Math.Clamp(app.Position.Y, area.Y, area.Y + area.Height - height);
        app.MoveAndResize(new RectInt32(x, y, width, height));
    }
}
