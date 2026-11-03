using Microsoft.Win32;

namespace Oyna.WinUI;

/// <summary>
/// Starts Oyna when this person signs in, but only while sharing is on.
///
/// The Run entry is the persisted "sharing was on" flag: turning sharing off
/// removes it, so a machine that is not sharing never wakes the app at login.
/// The entry starts the app with <c>--tray</c>; the window stays out of the
/// way and the host resumes sharing on its own.
/// </summary>
internal static class Autostart
{
    private const string RunKey = @"Software\Microsoft\Windows\CurrentVersion\Run";
    private const string ValueName = "Oyna";

    internal static bool IsEnabled()
    {
        using var key = Registry.CurrentUser.OpenSubKey(RunKey);
        return key?.GetValue(ValueName) is string;
    }

    internal static void Enable()
    {
        var exe = Environment.ProcessPath;
        if (string.IsNullOrEmpty(exe))
        {
            return;
        }
        using var key = Registry.CurrentUser.CreateSubKey(RunKey);
        key?.SetValue(ValueName, $"\"{exe}\" --tray");
        Log.Write("app", "autostart enabled");
    }

    internal static void Disable()
    {
        using var key = Registry.CurrentUser.OpenSubKey(RunKey, writable: true);
        if (key?.GetValue(ValueName) is null)
        {
            return;
        }
        key.DeleteValue(ValueName, throwOnMissingValue: false);
        Log.Write("app", "autostart disabled");
    }
}
