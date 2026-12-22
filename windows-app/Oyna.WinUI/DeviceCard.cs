using System.Globalization;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Media;

namespace Oyna.WinUI;

/// <summary>
/// One device on the Devices page: one of yours, found nearby, or both.
/// Immutable; the page replaces a card when anything about it changes.
/// </summary>
public sealed class DeviceCard
{
    public required string Name { get; init; }

    public required string Host { get; init; }

    public required ushort Port { get; init; }

    /// <summary>"host" or "loginwindow" from discovery.</summary>
    public string Role { get; init; } = "host";

    /// <summary>"pinned-tls13" or "legacy" from discovery; empty when not seen.</summary>
    public string Security { get; init; } = string.Empty;

    /// <summary>You added this device (it is in <see cref="DeviceMemory"/> or trusted by identity).</summary>
    public bool IsKnown { get; init; }

    /// <summary>Trust store resolved this advertised host as paired.</summary>
    public bool Paired { get; init; }

    /// <summary>Discovery saw it in the latest scans.</summary>
    public bool IsNearby { get; init; }

    /// <summary>Show the address line (Settings → Show technical details).</summary>
    public bool ShowDetails { get; init; }

    /// <summary>Canonical device name in the trust store / discovery.</summary>
    public string CanonicalName { get; init; } = string.Empty;

    /// <summary>Hex-encoded 32-byte Ed25519 key when paired, else empty.</summary>
    public string PublicKeyHex { get; init; } = string.Empty;

    /// <summary>Trust tier: 0 = My Devices, 1 = Saved, null = not paired.</summary>
    public byte? Kind { get; init; }

    /// <summary>When a session to it last opened, Unix seconds; 0 when never.</summary>
    public long LastUsedUnix { get; init; }

    public bool NeedsUpdate => Security == "legacy";

    public bool IsLoginScreen => Role == "loginwindow";

    public bool IsRoomPanel => string.Equals(Role, "room", StringComparison.OrdinalIgnoreCase);

    /// <summary>One line under the name, in the §3 words.</summary>
    public string StatusLine
    {
        get
        {
            if (NeedsUpdate)
            {
                return "Needs an Oyna update";
            }
            if (IsRoomPanel)
            {
                return Strings.Get("devices.room_unavailable");
            }
            if (!IsKnown)
            {
                return "New device nearby · Click to add";
            }
            var state = !IsNearby
                ? "Not seen nearby"
                : IsLoginScreen ? "At the login screen" : "Ready";
            var lastUsed = LastUsedText(LastUsedUnix, DateTimeOffset.UtcNow);
            return lastUsed.Length == 0 ? state : $"{state} · {lastUsed}";
        }
    }

    /// <summary>"Last used today", "Last used 3 days ago", …; empty when never used.</summary>
    internal static string LastUsedText(long lastUsedUnix, DateTimeOffset now)
    {
        if (lastUsedUnix <= 0)
        {
            return string.Empty;
        }
        var then = DateTimeOffset.FromUnixTimeSeconds(lastUsedUnix).ToLocalTime();
        var days = (now.ToLocalTime().Date - then.Date).Days;
        return days switch
        {
            <= 0 => Strings.Get("devices.last_used_today"),
            1 => Strings.Get("devices.last_used_yesterday"),
            < 7 => Strings.Format("devices.last_used_days", days),
            _ => Strings.Format("devices.last_used_date", then.ToString("MMM d", CultureInfo.CurrentCulture)),
        };
    }

    /// <summary>Address for developers only (N6).</summary>
    public string Detail => $"{Host}:{Port}";

    public Visibility DetailVisibility => ShowDetails ? Visibility.Visible : Visibility.Collapsed;

    public Visibility NearbyTagVisibility => IsKnown ? Visibility.Collapsed : Visibility.Visible;

    public string TierBadgeText => !IsKnown
        ? Strings.Get("devices.tier_nearby")
        : Kind == Native.DeviceKindSaved
            ? Strings.Get("devices.tier_saved")
            : Strings.Get("devices.tier_mine");

    public Visibility TierBadgeVisibility => Visibility.Visible;

    public SolidColorBrush StatusDotBrush
    {
        get
        {
            if (NeedsUpdate || IsLoginScreen)
            {
                return new SolidColorBrush(Windows.UI.Color.FromArgb(0xFF, 0xF5, 0x9E, 0x0B));
            }
            if (!IsKnown)
            {
                return new SolidColorBrush(Windows.UI.Color.FromArgb(0xFF, 0x55, 0xC6, 0xBE));
            }
            if (!IsNearby)
            {
                return new SolidColorBrush(Windows.UI.Color.FromArgb(0xFF, 0x8A, 0x94, 0x9E));
            }
            return new SolidColorBrush(Windows.UI.Color.FromArgb(0xFF, 0x22, 0xC5, 0x5E));
        }
    }

    public string CardKey => string.IsNullOrEmpty(CanonicalName) ? Name : CanonicalName;

    // Assigned before the card is published to the grid.
    internal bool Featured { get; set; }
    public double ArtworkSize => Featured ? 54 : 38;
    public double CardHeight => IsKnown ? 174 : 132;

    public double CardOpacity => IsKnown && !IsNearby ? 0.85 : 1.0;

    public double ThumbnailOpacity => Featured ? 0.30 : 0.10;

    /// <summary>Segoe Fluent Icons: Lock for the login screen, or device silhouette.</summary>
    public string Glyph => ConsoleExperience.ClassifyDeviceGlyph(Name, Role);

    public bool MatchesFilter(string? query) =>
        ConsoleExperience.MatchesDeviceFilter(query, Name, CanonicalName, StatusLine, Host, ShowDetails);

    /// <summary>One spoken label for the card: name first, then the status line.</summary>
    public string AccessibleName => $"{Name}, {StatusLine}";

    public string AccessibleHint => IsRoomPanel
        ? Strings.Get("devices.room_unavailable")
        : IsKnown
            ? "Opens this device in a window"
            : "Adds this device after you compare a code";

    internal bool SameAs(DeviceCard other) =>
        Name == other.Name && CanonicalName == other.CanonicalName &&
        PublicKeyHex == other.PublicKeyHex && Kind == other.Kind &&
        Host == other.Host && Port == other.Port &&
        Role == other.Role && Security == other.Security &&
        IsKnown == other.IsKnown && Paired == other.Paired &&
        IsNearby == other.IsNearby && ShowDetails == other.ShowDetails &&
        Featured == other.Featured && LastUsedUnix == other.LastUsedUnix;
}
