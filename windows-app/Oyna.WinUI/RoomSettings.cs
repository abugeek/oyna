using System.IO;

namespace Oyna.WinUI;

/// <summary>
/// Persists the last casted classroom/conference room (Phase 2 D3).
/// Allows one-click recast from the system tray: "Cast to Room 204".
/// </summary>
internal sealed class RoomSettings
{
    private readonly string _path;

    private RoomSettings(string path)
    {
        _path = path;
    }

    public string? RoomName { get; set; }
    public string? RoomAddress { get; set; }

    internal static RoomSettings Load(string? dataDirectory = null)
    {
        var dir = string.IsNullOrWhiteSpace(dataDirectory) ? App.DataDirectory : dataDirectory;
        var path = Path.Combine(dir, "room_cast.txt");
        try
        {
            if (File.Exists(path))
            {
                var content = File.ReadAllText(path).Trim();
                var parts = content.Split('|', 2);
                if (parts.Length == 2 && !string.IsNullOrWhiteSpace(parts[0]) && !string.IsNullOrWhiteSpace(parts[1]))
                {
                    return new RoomSettings(path)
                    {
                        RoomName = parts[0].Trim(),
                        RoomAddress = parts[1].Trim(),
                    };
                }
            }
        }
        catch (Exception ex) when (ex is IOException or UnauthorizedAccessException)
        {
            Log.Write("room", $"could not load room settings: {ex.Message}");
        }
        return new RoomSettings(path);
    }

    internal void Save()
    {
        try
        {
            var dir = Path.GetDirectoryName(_path);
            if (!string.IsNullOrEmpty(dir))
            {
                Directory.CreateDirectory(dir);
            }
            File.WriteAllText(_path, $"{RoomName?.Trim() ?? ""}|{RoomAddress?.Trim() ?? ""}");
        }
        catch (Exception ex) when (ex is IOException or UnauthorizedAccessException)
        {
            Log.Write("room", $"could not save room settings: {ex.Message}");
        }
    }
}
