namespace Oyna.WinUI;

/// OnInfo posts presenter creation to the UI thread. Video callbacks can run
/// before that post. Keep a decodable prefix until the presenter takes over.
/// The session serializes access with its presenter lock.
internal sealed class StartupFrames
{
    internal const int Capacity = 8;
    internal const int ByteLimit = 8 * 1024 * 1024;
    internal readonly record struct Frame(byte[] Data, ulong Pts, bool Keyframe);
    private readonly List<Frame> _frames = new(Capacity);
    private int _bytes;
    internal IReadOnlyList<Frame> Frames => _frames;
    internal bool NeedsKeyframe { get; private set; }

    internal void Reset()
    {
        _frames.Clear();
        _bytes = 0;
        NeedsKeyframe = false;
    }

    internal void Add(ReadOnlySpan<byte> bytes, ulong pts, bool keyframe)
    {
        if (keyframe) Reset();
        if (bytes.IsEmpty || bytes.Length > ByteLimit - _bytes || _frames.Count >= Capacity ||
            (!keyframe && (_frames.Count == 0 || NeedsKeyframe)))
        {
            // A gap breaks the chain. We can still show the retained picture.
            NeedsKeyframe = true;
            return;
        }
        _frames.Add(new Frame(bytes.ToArray(), pts, keyframe));
        _bytes += bytes.Length;
    }
}
