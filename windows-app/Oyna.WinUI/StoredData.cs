namespace Oyna.WinUI;

/// <summary>
/// Everything this app keeps on the PC: what it is, and how to erase it. Built
/// from the paths the app writes, so a new file has to be added here. Free of
/// WinUI types so it can be tested anywhere.
/// </summary>
internal static class StoredData
{
    private static readonly string[] SettingsFiles = ["devices.json", "match_screen.json", "onboarding.json"];

    /// <param name="Key">Names the texts: <c>stored.{Key}</c> and <c>stored.{Key}_detail</c>.</param>
    internal readonly record struct Item(string Key, long Bytes);

    internal static IReadOnlyList<Item> Items(string dataDirectory, string logDirectory)
    {
        var device = Path.Combine(dataDirectory, "device");
        var trust = Size(Path.Combine(device, "trust.sealed"));
        var sessions = Size(SessionHistoryFile.PathIn(device));
        Item[] items =
        [
            new("identity", Size(device) - trust - sessions),
            new("devices", trust),
            new("sessions", sessions),
            new("settings", SettingsFiles.Sum(name => Size(Path.Combine(dataDirectory, name)))),
            new("logs", Size(logDirectory)),
        ];
        return items.Where(item => item.Bytes > 0).ToList();
    }

    /// <summary>
    /// Erases all of it and returns what could not be deleted. The keys go
    /// first, so a failure later leaves only leftovers. The folder an older
    /// version used goes too: the next start would copy the keys back from it.
    /// <c>topology.json</c> stays: it restores this PC's own screens.
    /// </summary>
    internal static IReadOnlyList<string> Erase(string dataDirectory, string? oldDeviceDirectory, string logDirectory)
    {
        var left = new List<string>();
        if (oldDeviceDirectory is not null)
        {
            Delete(oldDeviceDirectory, left);
        }
        Delete(Path.Combine(dataDirectory, "device"), left);
        foreach (var name in SettingsFiles)
        {
            Delete(Path.Combine(dataDirectory, name), left);
            Delete(Path.Combine(dataDirectory, name + ".tmp"), left);
        }
        Delete(logDirectory, left);
        return left;
    }

    private static void Delete(string path, List<string> left)
    {
        var files = Files(path);
        foreach (var file in files)
        {
            try
            {
                File.Delete(file);
            }
            catch (Exception error) when (error is IOException or UnauthorizedAccessException)
            {
                left.Add(file);
            }
        }
        try
        {
            if (Directory.Exists(path) && Files(path).Length == 0)
            {
                Directory.Delete(path, recursive: true);
            }
        }
        catch (Exception error) when (error is IOException or UnauthorizedAccessException)
        {
            // Every file in it is gone; an empty folder says nothing about anyone.
        }
    }

    private static long Size(string path) => Files(path).Sum(file => new FileInfo(file).Length);

    private static string[] Files(string path) =>
        File.Exists(path) ? [path]
        : Directory.Exists(path) ? Directory.GetFiles(path, "*", SearchOption.AllDirectories)
        : [];
}
