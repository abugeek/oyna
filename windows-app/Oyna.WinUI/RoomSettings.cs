using System.IO;

namespace Oyna.WinUI;

/// <summary>
/// Persists the last casted classroom/conference room (Phase 2 D3).
/// Allows one-click recast from the system tray: "Cast to Room 204".
/// </summary>
internal sealed class RoomSettings
{
    private static readonly string SettingsPath = Path.Combine(
        Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData),
        "OynaData",
        "room_cast.txt");

    public string? RoomName { get; set; }
    public string? RoomAddress { get; set; }

    internal static RoomSettings Load()
    {
        try
        {
            if (File.Exists(SettingsPath))
            {
                var content = File.ReadAllText(SettingsPath).Trim();
                var parts = content.Split('|', 2);
                if (parts.Length == 2 && !string.IsNullOrWhiteSpace(parts[0]) && !string.IsNullOrWhiteSpace(parts[1]))
                {
                    return new RoomSettings
                    {
                        RoomName = parts[0].Trim(),
                        RoomAddress = parts[1].Trim(),
                    };
                }
            }
        }
        catch
        {
            // Non-critical persistence failure.
        }
        return new RoomSettings();
    }

    internal void Save()
    {
        try
        {
            var dir = Path.GetDirectoryName(SettingsPath);
            if (!string.IsNullOrEmpty(dir))
            {
                Directory.CreateDirectory(dir);
            }
            File.WriteAllText(SettingsPath, $"{RoomName?.Trim() ?? ""}|{RoomAddress?.Trim() ?? ""}");
        }
        catch
        {
            // Non-critical persistence failure.
        }
    }
}
