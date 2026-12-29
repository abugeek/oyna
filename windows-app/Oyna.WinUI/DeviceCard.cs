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

    /// <summary>It takes files, and can be asked to show this PC's screen, right now. Set by the page before the card is shown.</summary>
    internal bool TakesDrop { get; set; }

    /// <summary>An iPhone, or a device whose screen isn't shared: it can only get something.</summary>
    internal bool IsFilesOnly => !IsNearby && TakesDrop;

    public bool NeedsUpdate => Security == "legacy";

    public bool IsLoginScreen => Role == "loginwindow";

    /// <summary>One line under the name, in the §3 words.</summary>
    public string Battery { get; set; } = string.Empty;
    public string StatusLine
    {
        get
        {
            if (NeedsUpdate)
            {
                return Strings.Get("card.needs_update");
            }
            if (!IsKnown)
            {
                return Strings.Get("card.new_nearby");
            }
            var state = IsFilesOnly
                ? Strings.Get("drop.ready")
                : !IsNearby
                ? Strings.Get("card.not_seen")
                : IsLoginScreen ? Strings.Get("card.login_screen") : Strings.Get("card.ready");
            if (Battery.Length > 0) return $"{Battery} · {state}";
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

    /// <summary>
    /// Every card sits under a section heading that already says which kind it
    /// is (My devices, Saved, Nearby), so the corner badge would only repeat it.
    /// </summary>
    public Visibility TierBadgeVisibility => Visibility.Collapsed;

    /// <summary>
    /// The status dot uses the theme's own brushes so it matches light and dark
    /// mode: caution for the login screen or an update, Firuza for a new device,
    /// a neutral grey when away, and success when it's here and ready.
    /// </summary>
    public Brush StatusDotBrush
    {
        get
        {
            if (NeedsUpdate || IsLoginScreen)
            {
                return ThemeBrush("SystemFillColorCautionBrush", Windows.UI.Color.FromArgb(0xFF, 0x9D, 0x5D, 0x00));
            }
            if (!IsKnown)
            {
                return ThemeBrush("OynaAccentBrush", Windows.UI.Color.FromArgb(0xFF, 0x0E, 0x78, 0x72));
            }
            if (!IsNearby && !TakesDrop)
            {
                return ThemeBrush("SystemFillColorNeutralBrush", Windows.UI.Color.FromArgb(0xFF, 0x8A, 0x94, 0x9E));
            }
            return ThemeBrush("SystemFillColorSuccessBrush", Windows.UI.Color.FromArgb(0xFF, 0x0F, 0x7B, 0x0F));
        }
    }

    private static Brush ThemeBrush(string key, Windows.UI.Color fallback)
    {
        if (Application.Current?.Resources.TryGetValue(key, out var value) == true && value is Brush brush)
        {
            return brush;
        }
        return new SolidColorBrush(fallback);
    }

    public string CardKey => string.IsNullOrEmpty(CanonicalName) ? Name : CanonicalName;

    // Assigned before the card is published to the grid.
    internal bool Featured { get; set; }
    public double ArtworkSize => Featured ? 54 : 38;
    public double CardHeight => IsKnown ? 174 : 132;
    /// <summary>
    /// Your devices that aren't around right now have a faded picture (§6).
    /// Only the picture fades: the name and status line stay at full contrast,
    /// and a new device nearby is never faded because it's the one to act on.
    /// </summary>
    public double PictureOpacity => IsKnown && !IsNearby && !TakesDrop ? 0.6 : 1.0;

    public double ThumbnailOpacity => Featured ? 0.30 : 0.10;

    /// <summary>
    /// The live picture for cards in "My devices"; every other card keeps
    /// <see cref="PreviewSlot.None"/> and its silhouette. Set by the page
    /// before the card is shown, and not part of <see cref="SameAs"/>.
    /// </summary>
    public PreviewSlot Preview { get; set; } = PreviewSlot.None;

    /// <summary>Segoe Fluent Icons: Lock for the login screen, or device silhouette.</summary>
    public string Glyph => ConsoleExperience.ClassifyDeviceGlyph(Name, Role);

    /// <summary>One spoken label for the card: name first, then the status line.</summary>
    public string AccessibleName => $"{Name}, {StatusLine}";

    public string AccessibleHint => IsFilesOnly
        ? Strings.Get("devices.send_files")
        : IsKnown
        ? Strings.Get("card.opens_hint")
        : Strings.Get("card.adds_hint");

    internal bool SameAs(DeviceCard other) =>
        Battery == other.Battery &&
        Name == other.Name && CanonicalName == other.CanonicalName &&
        PublicKeyHex == other.PublicKeyHex && Kind == other.Kind &&
        Host == other.Host && Port == other.Port &&
        Role == other.Role && Security == other.Security &&
        IsKnown == other.IsKnown && Paired == other.Paired &&
        IsNearby == other.IsNearby && ShowDetails == other.ShowDetails &&
        Featured == other.Featured && TakesDrop == other.TakesDrop && LastUsedUnix == other.LastUsedUnix;
}
