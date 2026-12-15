using System.Text.Json;

namespace Oyna.WinUI;

/// <summary>One past visit, as the Rust host wrote it to sessions.json.</summary>
internal sealed record PastSession(
    string Peer,
    string Kind,
    DateTimeOffset StartedAt,
    DateTimeOffset? EndedAt,
    bool Control,
    uint FilesReceived);

/// <summary>
/// Reads the host's list of past sessions. Only the Rust host writes the
/// file; the shell reads it, newest first, and never trusts it to be well
/// formed (a bad file is an empty list, not a crash).
/// </summary>
internal static class SessionHistoryFile
{
    internal const string FileName = "sessions.json";

    /// <summary>Upper bound on what is read: the Rust side caps the file far below this.</summary>
    private const long MaxBytes = 512 * 1024;

    internal static string PathIn(string deviceDirectory) => Path.Combine(deviceDirectory, FileName);

    internal static IReadOnlyList<PastSession> Load(string deviceDirectory)
    {
        try
        {
            var path = PathIn(deviceDirectory);
            var info = new FileInfo(path);
            if (!info.Exists || info.Length > MaxBytes)
            {
                return Array.Empty<PastSession>();
            }
            return Parse(File.ReadAllText(path));
        }
        catch (Exception ex) when (ex is IOException or UnauthorizedAccessException)
        {
            return Array.Empty<PastSession>();
        }
    }

    internal static IReadOnlyList<PastSession> Parse(string json)
    {
        try
        {
            using var document = JsonDocument.Parse(json);
            if (!document.RootElement.TryGetProperty("entries", out var entries) ||
                entries.ValueKind != JsonValueKind.Array)
            {
                return Array.Empty<PastSession>();
            }
            var list = new List<PastSession>();
            foreach (var entry in entries.EnumerateArray())
            {
                if (entry.ValueKind != JsonValueKind.Object ||
                    !entry.TryGetProperty("startedAt", out var started) ||
                    !started.TryGetUInt64(out var startedAt))
                {
                    continue;
                }
                DateTimeOffset? ended = null;
                if (entry.TryGetProperty("endedAt", out var end) && end.TryGetUInt64(out var endedAt))
                {
                    ended = FromUnix(endedAt);
                }
                list.Add(new PastSession(
                    entry.TryGetProperty("peer", out var peer) && peer.ValueKind == JsonValueKind.String
                        ? peer.GetString() ?? ""
                        : "",
                    entry.TryGetProperty("kind", out var kind) && kind.ValueKind == JsonValueKind.String
                        ? kind.GetString() ?? "guest"
                        : "guest",
                    FromUnix(startedAt),
                    ended,
                    entry.TryGetProperty("control", out var control) && control.ValueKind == JsonValueKind.True,
                    entry.TryGetProperty("filesReceived", out var files) && files.TryGetUInt32(out var count)
                        ? count
                        : 0));
            }
            list.Reverse();
            return list;
        }
        catch (JsonException)
        {
            return Array.Empty<PastSession>();
        }
    }

    private static DateTimeOffset FromUnix(ulong seconds) =>
        DateTimeOffset.FromUnixTimeSeconds((long)Math.Min(seconds, 253402300799UL));

    /// <summary>One line under the name: what they could do, how long, files.</summary>
    internal static string Detail(PastSession session)
    {
        var parts = new List<string>
        {
            Strings.Get(session.Control ? "history.control" : "history.watch"),
        };
        if (session.EndedAt is { } end)
        {
            var minutes = Math.Max(1, (int)Math.Max(0, (end - session.StartedAt).TotalMinutes));
            parts.Add(Strings.Format("history.minutes", minutes));
        }
        else
        {
            parts.Add(Strings.Get("history.no_end"));
        }
        if (session.FilesReceived > 0)
        {
            parts.Add(Strings.Format("history.files", session.FilesReceived));
        }
        return string.Join(" · ", parts);
    }
}
