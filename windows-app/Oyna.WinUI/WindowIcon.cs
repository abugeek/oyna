using Microsoft.UI.Windowing;

namespace Oyna.WinUI;

/// <summary>Gives every window the Oyna mark in its title bar and taskbar button.</summary>
internal static class WindowIcon
{
    public static void Apply(AppWindow window)
    {
        var path = Path.Combine(AppContext.BaseDirectory, "Oyna.ico");
        if (!File.Exists(path))
        {
            Log.Write("window", $"icon file missing: {path}");
            return;
        }
        try
        {
            window.SetIcon(path);
        }
        catch (Exception error)
        {
            Log.Write("window", $"could not set the window icon: {error.Message}");
        }
    }
}
