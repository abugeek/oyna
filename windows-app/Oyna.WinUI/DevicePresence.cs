namespace Oyna.WinUI;

/// <summary>
/// The live line on a device in "Devices that can open this PC": connected
/// now, or when it last opened this PC. Phones and tablets never announce
/// themselves on the network, so this is what the PC honestly knows about
/// them: who is here now, and when each one was here last.
/// </summary>
internal static class DevicePresence
{
    private const ulong Hour = 3600;
    private const ulong Day = 24 * Hour;

    /// <param name="connected">The host says this device is connected now.</param>
    /// <param name="lastSeenUnix">When it last opened this PC, in Unix seconds; 0 for never.</param>
    /// <param name="nowUnix">The current time in Unix seconds.</param>
    /// <remarks>
    /// The engine saves "last seen" at most once an hour, so anything inside
    /// the last hour reads as "in the last hour" rather than a minute count
    /// that could be wrong.
    /// </remarks>
    internal static string Describe(bool connected, ulong lastSeenUnix, ulong nowUnix)
    {
        if (connected)
        {
            return Strings.Get("devices.connected_now");
        }
        if (lastSeenUnix == 0)
        {
            return Strings.Get("devices.never_used");
        }
        var age = nowUnix > lastSeenUnix ? nowUnix - lastSeenUnix : 0;
        if (age < Hour)
        {
            return Strings.Get("devices.used_recently");
        }
        if (age < Day)
        {
            return Strings.Format("devices.used_hours", age / Hour);
        }
        if (age < 2 * Day)
        {
            return Strings.Get("devices.used_yesterday");
        }
        return Strings.Format("devices.used_days", age / Day);
    }

    /// <summary>
    /// How a visitor that is not one of your devices is named in a prompt:
    /// the name it gave itself in quotes, then its network address without
    /// the port, so a made-up name never hides where the request comes from.
    /// With no name, the address alone.
    /// </summary>
    internal static string VisitorLabel(string address, string? claimedName)
    {
        if (string.IsNullOrWhiteSpace(claimedName))
        {
            return address;
        }
        var host = address;
        if (address.StartsWith('[') && address.IndexOf("]:", StringComparison.Ordinal) is var close and > 0)
        {
            host = address[1..close];
        }
        else
        {
            var colon = address.LastIndexOf(':');
            if (colon > 0 && address.IndexOf(':') == colon)
            {
                host = address[..colon];
            }
        }
        return $"\u201C{claimedName.Trim()}\u201D ({host})";
    }
}
