namespace Oyna.WinUI;

/// <summary>What the device list hands to a new session window.</summary>
internal sealed class SessionOptions
{
    public required string Host { get; init; }

    public ushort Port { get; init; } = 5901;

    public int Auth { get; init; } = Native.AuthDevice;

    public string PairingCode { get; init; } = string.Empty;

    public ushort Width { get; init; } = 2560;

    public ushort Height { get; init; } = 1440;

    public ushort Fps { get; init; } = 60;

    public uint BitrateKbps { get; init; } = 20_000;

    /// <summary>Wire codec id when <see cref="CodecMask"/> is zero.</summary>
    public byte Codec { get; init; }

    /// <summary>Codecs to offer; zero asks for <see cref="Codec"/> alone.</summary>
    public byte CodecMask { get; init; } = Native.CodecMaskAll;
}
