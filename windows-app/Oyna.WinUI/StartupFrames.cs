namespace Oyna.WinUI;

/// Video callbacks can run before the UI attaches the swap chain.
/// Keep a decodable prefix until the presenter takes over.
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

/// One background composition surface per first stream. The session gate
/// serializes adoption and cancellation. Closing a window never waits for
/// the device driver, even if the UI dispatch never runs.
internal sealed class OpeningPresenter(Task<IntPtr> creation, Action<IntPtr> destroy)
{
    private Task<IntPtr>? _pending = creation;

    internal IntPtr Take()
    {
        if (_pending is not { IsCompletedSuccessfully: true } ready) return IntPtr.Zero;
        _pending = null;
        return ready.Result;
    }

    internal void Discard()
    {
        if (_pending is not { } pending) return;
        _pending = null;
        _ = pending.ContinueWith(result =>
        {
            if (result.IsCompletedSuccessfully && result.Result != IntPtr.Zero)
                destroy(result.Result);
        }, TaskScheduler.Default);
    }
}
