using System.Runtime.InteropServices;
using WinRT;
using Windows.Media;
using Windows.Media.Audio;
using Windows.Media.MediaProperties;
using Windows.Media.Render;

namespace Oyna.WinUI;

/// <summary>
/// Plays the host's PCM audio through the Windows audio engine.
///
/// The final design (plan 04) decodes and renders audio in Rust; this is the
/// shell half that proves the negotiated PCM stream reaches the speakers'
/// device. Opus packets are skipped here until the native player lands.
/// </summary>
internal sealed class AudioPlayer : IDisposable
{
    private readonly object _gate = new();
    private AudioGraph? _graph;
    private AudioFrameInputNode? _node;
    private long _frames;
    private long _dropped;
    private int _peak;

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
            var settings = new AudioGraphSettings(AudioRenderCategory.Media)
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

    /// <summary>Queue one interleaved 16-bit PCM packet. Safe from any thread.</summary>
    internal unsafe void Push(byte* data, nuint length, int sampleRate, int channels, byte encoding)
    {
        if (encoding != 1)
        {
            if (Interlocked.Increment(ref _dropped) == 1)
            {
                Log.Write("audio", $"ignoring non-PCM audio (encoding {encoding})");
            }
            return;
        }
        if (data is null || length == 0 || length > 1_000_000)
        {
            return;
        }
        if (sampleRate != 48_000 || channels != 2 || (length & 1) != 0)
        {
            if (Interlocked.Increment(ref _dropped) == 1)
            {
                Log.Write("audio", $"ignoring {sampleRate} Hz, {channels} channel audio");
            }
            return;
        }

        var peak = Peak(data, length);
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
            frame.Duration = TimeSpan.FromSeconds((double)(length / 4) / sampleRate);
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
