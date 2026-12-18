namespace Oyna.WinUI;

internal enum StreamQualityLevel
{
    Connecting,
    Sharp,
    Adjusting,
    Reconnecting,
    Paused,
    Disconnected,
}

/// <summary>
/// Pure-C# UI presentation helpers shared by the WinUI console and unit tests:
/// plain-language stream quality evaluation, device silhouette classification,
/// and instant device filtering.
/// </summary>
internal static class ConsoleExperience
{
    internal static StreamQualityLevel EvaluateStreamQuality(
        bool isConnected,
        bool isPaused,
        bool isReconnecting,
        double rttMs,
        double lossPct,
        ulong decodeFailures)
    {
        if (isPaused)
        {
            return StreamQualityLevel.Paused;
        }
        if (isReconnecting)
        {
            return StreamQualityLevel.Reconnecting;
        }
        if (!isConnected)
        {
            return StreamQualityLevel.Connecting;
        }
        if (lossPct >= 2.0 || rttMs >= 85.0 || decodeFailures > 0)
        {
            return StreamQualityLevel.Adjusting;
        }
        return StreamQualityLevel.Sharp;
    }

    internal static string GetQualityWord(StreamQualityLevel level, string? language = null) =>
        level switch
        {
            StreamQualityLevel.Connecting => Strings.Get("quality.connecting", language),
            StreamQualityLevel.Sharp => Strings.Get("quality.sharp", language),
            StreamQualityLevel.Adjusting => Strings.Get("quality.adjusting", language),
            StreamQualityLevel.Reconnecting => Strings.Get("quality.reconnecting", language),
            StreamQualityLevel.Paused => Strings.Get("quality.paused", language),
            StreamQualityLevel.Disconnected => Strings.Get("quality.disconnected", language),
            _ => Strings.Get("quality.connecting", language),
        };

    internal static string FormatSessionStatusLine(
        string deviceName,
        StreamQualityLevel level,
        string? technicalSummary,
        bool showTechnicalDetails,
        string? language = null)
    {
        var word = GetQualityWord(level, language);
        if (showTechnicalDetails && !string.IsNullOrWhiteSpace(technicalSummary))
        {
            return $"{word} · {technicalSummary}";
        }
        if (!string.IsNullOrWhiteSpace(deviceName))
        {
            return $"{deviceName} · {word}";
        }
        return word;
    }

    internal static string FormatUnreachableMessage(string? deviceName, string? language = null)
    {
        var label = string.IsNullOrWhiteSpace(deviceName) ? Strings.Get("console.this_device") : deviceName.Trim();
        var template = Strings.Get("session.unreachable", language);
        return string.Format(System.Globalization.CultureInfo.CurrentCulture, template, label);
    }

    /// <summary>
    /// Maps a device name and role to a Segoe Fluent Icons glyph:
    /// Lock for login screen, Phone, Tablet, Laptop, or Monitor.
    /// </summary>
    internal static string ClassifyDeviceGlyph(string? name, string? role)
    {
        if (string.Equals(role, "loginwindow", StringComparison.OrdinalIgnoreCase))
        {
            return "\uE72E";
        }
        if (!string.IsNullOrWhiteSpace(name))
        {
            var lower = name.Trim().ToLowerInvariant();
            if (ContainsAny(lower, "iphone", "phone", "android", "galaxy", "pixel", "redmi", "honor", "xiaomi", "oneplus"))
            {
                if (ContainsAny(lower, "galaxy tab", "tablet", "ipad"))
                {
                    return "\uE70A";
                }
                return "\uE8EA";
            }
            if (ContainsAny(lower, "ipad", "tablet", "surface pro"))
            {
                return "\uE70A";
            }
            if (ContainsAny(lower, "macbook", "laptop", "notebook", "thinkpad", "xps", "zenbook", "surface laptop"))
            {
                return "\uE7F8";
            }
        }
        return "\uE7F4";
    }

    internal static bool MatchesDeviceFilter(
        string? query,
        string displayName,
        string canonicalName,
        string statusLine,
        string host,
        bool showDetails)
    {
        if (string.IsNullOrWhiteSpace(query))
        {
            return true;
        }
        var needle = query.Trim();
        if (displayName.Contains(needle, StringComparison.OrdinalIgnoreCase) ||
            canonicalName.Contains(needle, StringComparison.OrdinalIgnoreCase) ||
            statusLine.Contains(needle, StringComparison.OrdinalIgnoreCase))
        {
            return true;
        }
        return showDetails && host.Contains(needle, StringComparison.OrdinalIgnoreCase);
    }

    private static bool ContainsAny(string haystack, params string[] needles)
    {
        foreach (var needle in needles)
        {
            if (haystack.Contains(needle, StringComparison.Ordinal))
            {
                return true;
            }
        }
        return false;
    }
}
