using Microsoft.UI.Xaml;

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
                return IsNearby ? "Classroom panel · Click to cast" : "Not seen nearby";
            }
            if (!IsKnown)
            {
                return "New device nearby · Click to add";
            }
            if (!IsNearby)
            {
                return "Not seen nearby";
            }
            return IsLoginScreen ? "At the login screen" : "Ready";
        }
    }

    /// <summary>Address for developers only (N6).</summary>
    public string Detail => $"{Host}:{Port}";

    public Visibility DetailVisibility => ShowDetails ? Visibility.Visible : Visibility.Collapsed;

    public Visibility NearbyTagVisibility => IsKnown ? Visibility.Collapsed : Visibility.Visible;

    /// <summary>Nearby and not-seen cards are dimmed (§6 Nearby card).</summary>
    public double CardOpacity => IsKnown && IsNearby ? 1.0 : 0.72;

    public double ThumbnailOpacity => IsKnown ? 0.85 : 0.3;

    /// <summary>Segoe Fluent Icons: Lock for the login screen, otherwise a monitor.</summary>
    public string Glyph => IsLoginScreen ? "" : "";

    /// <summary>One spoken label for the card: name first, then the status line.</summary>
    public string AccessibleName => $"{Name}, {StatusLine}";

    public string AccessibleHint => IsRoomPanel
        ? "Casts this PC to this classroom panel"
        : IsKnown
            ? "Opens this device in a window"
            : "Adds this device after you compare a code";

    internal bool SameAs(DeviceCard other) =>
        Name == other.Name && Host == other.Host && Port == other.Port &&
        Role == other.Role && Security == other.Security &&
        IsKnown == other.IsKnown && Paired == other.Paired &&
        IsNearby == other.IsNearby && ShowDetails == other.ShowDetails;
}
