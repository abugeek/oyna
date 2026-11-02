namespace Oyna.WinUI;

/// <summary>One row in the device list.</summary>
public sealed class HostItem
{
    public required string Name { get; init; }

    public required string Host { get; init; }

    public required ushort Port { get; init; }

    public required string Role { get; init; }

    public required string Security { get; init; }

    /// One spoken label for the list row: name first, then the status line.
    public string AccessibleName => $"{Name}, {Detail}";

    public string Detail
    {
        get
        {
            var role = Role switch
            {
                "host" => "ready",
                "loginwindow" => "at the login screen",
                _ => "computer",
            };
            var security = Security switch
            {
                "pinned-tls13" => "trusted TLS",
                "legacy" => "old, insecure version",
                _ => "security unknown",
            };
            return $"{Host}:{Port} · {role} · {security}";
        }
    }

    public bool LooksInsecure => Security == "legacy";

    public bool SupportsHosting => Role == "host" && Security != "legacy";
}
