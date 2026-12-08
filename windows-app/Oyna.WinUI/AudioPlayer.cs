using System.Runtime.InteropServices;
using Concentus;
using WinRT;
using Windows.Media;
using Windows.Media.Audio;
using Windows.Media.MediaProperties;
using Windows.Media.Render;

namespace Oyna.WinUI;

/// <summary>
/// Plays the host's PCM audio through the Windows audio engine.
///
/// The host sends Opus when the viewer asks for it; Concentus decodes it to
/// the same 48 kHz stereo 16-bit frames the AudioGraph already takes. PCM is
/// still accepted for an older host or a host with Opus disabled. The final
/// design (plan 04 M4) moves the player into Rust; this is the shell half.
/// </summary>
internal sealed class AudioPlayer : IDisposable
{
    private const ulong MaxQueuedSamples = 48_000 * 100 / 1_000; // 100 ms backlog cap
    private const ulong MaxConcealQueuedSamples = 48_000 * 40 / 1_000; // skip PLC above 40 ms
    private readonly object _gate = new();
    private AudioGraph? _graph;
    private AudioFrameInputNode? _node;
    private long _frames;
    private long _dropped;
    private long _trims;
    private int _peak;
    private IOpusDecoder? _opus;
    private short[] _pcm = Array.Empty<short>();
    private bool _opusFailed;
    private double _volume = 1.0;
    private bool _muted;

    internal bool IsRunning
    {
        get
        {
            lock (_gate)
            {
                return _node is not null;
            }
        }
    }

    internal async Task<bool> StartAsync()
    {
        AudioGraph graph;
        lock (_gate)
        {
            if (_node is not null)
            {
                return true;
            }
        }

        try
        {
            var settings = new AudioGraphSettings(AudioRenderCategory.GameEffects)
            {
                QuantumSizeSelectionMode = QuantumSizeSelectionMode.LowestLatency,
            };
            var result = await AudioGraph.CreateAsync(settings);
            if (result.Status != AudioGraphCreationStatus.Success)
            {
                Log.Write("audio", $"AudioGraph.CreateAsync: {result.Status}");
                return false;
            }
            graph = result.Graph;
            var output = await graph.CreateDeviceOutputNodeAsync();
            if (output.Status != AudioDeviceNodeCreationStatus.Success)
            {
                Log.Write("audio", $"CreateDeviceOutputNodeAsync: {output.Status}");
                graph.Dispose();
                return false;
            }

            var format = AudioEncodingProperties.CreatePcm(48_000, 2, 16);
            var node = graph.CreateFrameInputNode(format);
            node.AddOutgoingConnection(output.DeviceOutputNode);
            lock (_gate)
            {
                node.OutgoingGain = _muted ? 0.0 : _volume;
            }
            node.Start();
            graph.Start();

            lock (_gate)
            {
                _graph = graph;
                _node = node;
            }
            Log.Write("audio", "PCM render graph started at 48000 Hz, 2 channels");
            return true;
        }
        catch (Exception error)
        {
            Log.Write("audio", $"could not start audio: {error.Message}");
            return false;
        }
    }

    /// <summary>Volume 0..1 and mute. Applies now, and to a graph still starting.</summary>
    internal void SetVolume(double volume, bool muted)
    {
        lock (_gate)
        {
            _volume = Math.Clamp(volume, 0.0, 1.0);
            _muted = muted;
            if (_node is not null)
            {
                _node.OutgoingGain = _muted ? 0.0 : _volume;
            }
        }
    }

    /// <summary>Queue one audio packet. Safe from any thread.</summary>
    internal unsafe void Push(
        byte* data,
        nuint length,
        uint sampleRate,
        uint lostBefore,
        ushort samplesPerFrame,
        byte channels,
        byte encoding)
    {
        if (encoding == 1)
        {
            if (data is not null && length != 0 && length <= 1_000_000 &&
                sampleRate == 48_000 && channels == 2 && (length & 1) == 0)
            {
                PushPcm(data, (int)length);
            }
            else if (Interlocked.Increment(ref _dropped) == 1)
            {
                Log.Write("audio", $"ignoring {sampleRate} Hz, {channels} channel PCM");
            }
            return;
        }
        if (encoding == 2)
        {
            PushOpus(data, (int)length, lostBefore, samplesPerFrame, channels);
            return;
        }
        if (Interlocked.Increment(ref _dropped) == 1)
        {
            Log.Write("audio", $"ignoring unsupported audio encoding {encoding}");
        }
    }

    /// <summary>Decodes Opus packets and conceals the gaps the host reported.</summary>
    private unsafe void PushOpus(
        byte* data,
        int length,
        uint lostBefore,
        ushort samplesPerFrame,
        byte channels)
    {
        if (_opusFailed || data is null || length <= 0 || length > 1_000_000 || channels != 2)
        {
            return;
        }
        try
        {
            if (_opus is null)
            {
                _opus = OpusCodecFactory.CreateDecoder(48_000, 2);
                Log.Write("audio", "Opus decoder started at 48000 Hz, 2 channels");
            }
            var frameSize = samplesPerFrame > 0 ? samplesPerFrame : 960;
            var needed = frameSize * channels;
            if (_pcm.Length < needed)
            {
                _pcm = new short[needed];
            }
            var pcm = _pcm.AsSpan(0, needed);

            // The host tells us how many packets were lost; decode concealment
            // frames only when the output node is not already deep in backlog,
            // so loss bursts never lock in permanent audio lag.
            var queued = QueuedSamples();
            var conceal = queued <= MaxConcealQueuedSamples
                ? (int)Math.Min(lostBefore, 5)
                : 0;
            for (var i = 0; i < conceal; i++)
            {
                var filled = _opus.Decode(ReadOnlySpan<byte>.Empty, pcm, frameSize, false);
                if (filled > 0)
                {
                    fixed (short* samples = _pcm)
                    {
                        PushPcm((byte*)samples, filled * channels * 2);
                    }
                }
            }

            var decoded = _opus.Decode(
                new ReadOnlySpan<byte>(data, length), pcm, frameSize, false);
            if (decoded > 0)
            {
                fixed (short* samples = _pcm)
                {
                    PushPcm((byte*)samples, decoded * channels * 2);
                }
            }
        }
        catch (Exception error)
        {
            _opusFailed = true;
            Log.Write("audio", $"Opus decode failed; keeping the last audio state: {error.Message}");
        }
    }

    /// <summary>Queues already-decoded 48 kHz stereo 16-bit PCM.</summary>
    private unsafe void PushPcm(byte* data, int length)
    {
        var peak = Peak(data, (nuint)length);
        InterlockedMax(ref _peak, peak);

        AudioFrameInputNode? node;
        lock (_gate)
        {
            node = _node;
        }
        if (node is null)
        {
            return;
        }

        try
        {
            // Keep AudioGraph near the live edge: without a cap, a Wi-Fi
            // burst or startup spike stays permanently queued in the node.
            if (node.QueuedSampleCount > MaxQueuedSamples)
            {
                node.DiscardQueuedFrames();
                var trims = Interlocked.Increment(ref _trims);
                if (trims == 1 || trims % 20 == 0)
                {
                    Log.Write("audio", $"trimmed AudioGraph backlog to live edge (count={trims})");
                }
            }
            var frame = new AudioFrame((uint)length);
            using (var buffer = frame.LockBuffer(AudioBufferAccessMode.Write))
            using (var reference = buffer.CreateReference())
            {
                // CsWinRT projects WinRT objects as IInspectable; `As` asks
                // for the raw COM interface behind IMemoryBufferReference.
                var access = reference.As<IMemoryBufferByteAccess>();
                access.GetBuffer(out var destination, out var capacity);
                if (destination is null || capacity < length)
                {
                    frame.Dispose();
                    return;
                }
                Buffer.MemoryCopy(data, destination, capacity, length);
            }
            // Both paths deliver 48 kHz stereo 16-bit samples: 4 bytes a frame.
            frame.Duration = TimeSpan.FromSeconds((double)(length / 4) / 48_000);
            node.AddFrame(frame);
            frame.Dispose();
            Interlocked.Increment(ref _frames);
            if (Interlocked.Read(ref _frames) % 500 == 0)
            {
                Log.Write(
                    "audio",
                    $"frames={Interlocked.Read(ref _frames)} peak={Interlocked.Exchange(ref _peak, 0)} dropped={Interlocked.Read(ref _dropped)}");
            }
        }
        catch (Exception error)
        {
            if (Interlocked.Increment(ref _dropped) == 1)
            {
                Log.Write("audio", $"AddFrame failed: {error.Message}");
            }
        }
    }

    private ulong QueuedSamples()
    {
        AudioFrameInputNode? node;
        lock (_gate)
        {
            node = _node;
        }
        return node?.QueuedSampleCount ?? 0;
    }

    private static unsafe int Peak(byte* data, nuint length)
    {
        var peak = 0;
        var samples = (int)(length / 2);
        var pcm = (short*)data;
        for (var index = 0; index < samples; index++)
        {
            var value = Math.Abs((int)pcm[index]);
            if (value > peak)
            {
                peak = value;
            }
        }
        return peak;
    }

    private static void InterlockedMax(ref int target, int value)
    {
        var current = Volatile.Read(ref target);
        while (value > current)
        {
            var seen = Interlocked.CompareExchange(ref target, value, current);
            if (seen == current)
            {
                return;
            }
            current = seen;
        }
    }

    public void Dispose()
    {
        AudioGraph? graph;
        AudioFrameInputNode? node;
        lock (_gate)
        {
            graph = _graph;
            node = _node;
            _graph = null;
            _node = null;
        }
        try
        {
            node?.Stop();
            node?.Dispose();
            graph?.Dispose();
        }
        catch (Exception error)
        {
            Log.Write("audio", $"dispose: {error.Message}");
        }
    }

    [ComImport]
    [Guid("5B0D3235-4DBA-4D44-865E-8F1D0E4FD04D")]
    [InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
    private unsafe interface IMemoryBufferByteAccess
    {
        void GetBuffer(out byte* buffer, out uint capacity);
    }
}
