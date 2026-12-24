namespace Oyna.WinUI;

/// <summary>What a Drop holds, as the other screen names it. Only the file names are looked at.</summary>
internal static class DropContent
{
    internal const int Files = 0;
    internal const int Photos = 1;
    internal const int Videos = 2;

    private static readonly HashSet<string> PhotoEndings = new(StringComparer.OrdinalIgnoreCase)
    {
        ".jpg", ".jpeg", ".png", ".gif", ".bmp", ".webp", ".heic", ".heif", ".avif", ".tif", ".tiff",
    };

    private static readonly HashSet<string> VideoEndings = new(StringComparer.OrdinalIgnoreCase)
    {
        ".mp4", ".mov", ".m4v", ".mkv", ".avi", ".webm", ".wmv",
    };

    internal static int Of(IEnumerable<string> files)
    {
        var kinds = files.Select(file => Path.GetExtension(file)).Select(ending =>
            PhotoEndings.Contains(ending) ? Photos : VideoEndings.Contains(ending) ? Videos : Files).Distinct().ToList();
        return kinds.Count == 1 ? kinds[0] : Files;
    }
}
