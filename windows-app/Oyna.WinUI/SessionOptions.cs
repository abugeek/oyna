namespace Oyna.WinUI;

/// <summary>What the device list hands to a new session window.</summary>
internal sealed class SessionOptions
{
    public long StartedAt { get; init; }
    public bool FromCard { get; init; }
    public bool ShowDetails { get; init; }
    public byte[]? ListenKey { get; init; }

    public required string Host { get; init; }

    public ushort Port { get; init; } = Native.DefaultPort;

    /// <summary>What the window title calls the device; the address when empty.</summary>
    public string DisplayName { get; init; } = string.Empty;

    public int Auth { get; init; } = Native.AuthDevice;

    public string PairingCode { get; init; } = string.Empty;

    public ushort Width { get; init; } = 2560;

    public ushort Height { get; init; } = 1440;

    public ushort Fps { get; init; } = 60;

    // 20 Mbit/s is the host's ceiling and gives 1440p60 HEVC headroom for motion;
    // the quality-first ABR only steps down on sustained heavy loss.
    public uint BitrateKbps { get; init; } = 20_000;

    /// <summary>Wire codec id when <see cref="CodecMask"/> is zero.</summary>
    public byte Codec { get; init; }

    /// <summary>Codecs to offer; zero asks for <see cref="Codec"/> alone.</summary>
    public byte CodecMask { get; init; } = Native.CodecMaskAll;

    /// <summary>Optional file paths to send as soon as the session starts streaming.</summary>
    public IReadOnlyList<string>? InitialFilesToSend { get; init; }

    /// <summary>
    /// One of My Devices: the clipboard follows the person both ways without
    /// asking. Saved and one-time sessions keep the clipboard to themselves.
    /// </summary>
    public bool IsMine { get; init; }

    /// <summary>
    /// The device is a Mac this PC has paired with: Ctrl is sent as Command,
    /// so Ctrl+C and Ctrl+V copy and paste there.
    /// </summary>
    public bool HostIsMac { get; init; }

    internal ConnectRequest ToRequest(IntPtr host, IntPtr code) => new()
    {
        Host = host,
        PairingCode = code,
        Port = Port,
        Width = Width,
        Height = Height,
        Fps = Fps,
        BitrateKbps = BitrateKbps,
        Auth = Auth,
        Quality = 0,
        Transport = Native.TransportUdp,
        Codec = Codec,
        CodecMask = CodecMask,
    };
}
