using System.Text;

namespace Oyna.WinUI;

internal sealed class ClipboardPolicy
{
    internal uint Seen { get; private set; }
    internal long ChangedAt { get; private set; }
    // The writer checks for a new baseline just outside the lock, before EmptyClipboard.
    private volatile int _generation;
    internal int Generation => _generation;
    private bool _writing;

    internal bool TryBeginWrite(int generation, ulong expected, uint current)
    {
        if (_writing || generation != Generation || !Matches(expected, Seen) || !Matches(expected, current))
            return false;
        _writing = true;
        return true;
    }

    internal void FinishWrite(uint afterClose, bool stillOwner)
    {
        _writing = false;
        if (stillOwner) Remember(afterClose);
    }

    // Baselines and our writes cancel reads without publishing a copy.
    internal void Remember(uint token)
    {
        Seen = token;
        _generation++;
    }

    internal bool Observe(uint token, long now)
    {
        if (_writing || Seen == token) return false;
        Remember(token);
        ChangedAt = now;
        return true;
    }

    // A busy clipboard may never post another notification. Retry the same
    // observation or adopt the latest token, unless another handler took over.
    internal bool Retry(int generation, int retry, uint token, long now)
    {
        if (_writing || generation != Generation || retry > 2) return false;
        return Matches(token, Seen) || Observe(token, now);
    }

    internal void Baseline(uint token, long now)
    {
        Remember(token);
        // The age since observation is a conservative lower bound.
        ChangedAt = now;
    }

    internal const int Limit = 65_536;
    internal static readonly UTF8Encoding Utf8 = new(false, true);

    internal static bool Active(bool receiving, bool awake, bool unlocked, bool sessionFree) =>
        receiving && awake && unlocked && sessionFree;

    internal static bool Matches(ulong expected, uint current) => current != 0 && current == expected;

    internal static bool MayRead(bool excluded, int? history, int? cloud) =>
        !excluded && history == 1 && cloud == 1;

    internal static byte[]? Encode(ReadOnlySpan<char> text)
    {
        int end = text.IndexOf('\0');
        if (end <= 0 || end > Limit) return null;
        try
        {
            int length = Utf8.GetByteCount(text[..end]);
            if (length > Limit) return null;
            var bytes = new byte[length];
            Utf8.GetBytes(text[..end], bytes);
            return bytes;
        }
        catch (EncoderFallbackException)
        {
            return null;
        }
    }
}
