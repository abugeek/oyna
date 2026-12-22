using System.Buffers;
using System.ComponentModel;
using System.Runtime.InteropServices;
using Microsoft.UI.Dispatching;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Media;

namespace Oyna.WinUI;

/// <summary>
/// The live picture on one card. Cards are rebuilt on every scan; the slot
/// for a device stays the same object, so its picture survives a rebuild and
/// a new picture shows without replacing the card.
/// </summary>
public sealed class PreviewSlot : INotifyPropertyChanged
{
    private ImageSource? _image;

    public ImageSource? Image
    {
        get => _image;
        internal set
        {
            _image = value;
            PropertyChanged?.Invoke(this, new PropertyChangedEventArgs(nameof(Image)));
            PropertyChanged?.Invoke(this, new PropertyChangedEventArgs(nameof(ImageVisibility)));
            PropertyChanged?.Invoke(this, new PropertyChangedEventArgs(nameof(PlaceholderVisibility)));
        }
    }

    public Visibility ImageVisibility => _image is null ? Visibility.Collapsed : Visibility.Visible;

    /// <summary>The device silhouette shows until there is a picture.</summary>
    public Visibility PlaceholderVisibility => _image is null ? Visibility.Visible : Visibility.Collapsed;

    /// <summary>The slot of cards that never get a picture.</summary>
    internal static PreviewSlot None { get; } = new();

    public event PropertyChangedEventHandler? PropertyChanged;
}

/// <summary>
/// Live pictures on the cards of your own devices (see
/// <see cref="CardPreviewPolicy"/>). Each picture is one keyframe from a
/// pre-connected session that never activates, so the other device shows no
/// banner and starts no stream; Windows' own H.264 decoder turns it into
/// pixels inside oyna_win_ffi.
/// </summary>
internal sealed class CardPreviews
{
    private readonly DispatcherQueue _dispatcher;
    private readonly Dictionary<string, PreviewSlot> _slots = new(StringComparer.OrdinalIgnoreCase);
    private readonly Dictionary<string, DateTimeOffset> _lastAsked = new(StringComparer.OrdinalIgnoreCase);
    private readonly HashSet<string> _inFlight = new(StringComparer.OrdinalIgnoreCase);

    internal CardPreviews(DispatcherQueue dispatcher)
    {
        _dispatcher = dispatcher;
    }

    internal PreviewSlot SlotFor(string key)
    {
        if (!_slots.TryGetValue(key, out var slot))
        {
            slot = new PreviewSlot();
            _slots[key] = slot;
        }
        return slot;
    }

    /// <summary>Drops the picture of a device that was removed or forgotten.</summary>
    internal void Forget(string key)
    {
        if (_slots.TryGetValue(key, out var slot))
        {
            slot.Image = null;
        }
        _lastAsked.Remove(key);
    }

    /// <summary>Asks every eligible card that is due. Called after each scan.</summary>
    internal void Refresh(IEnumerable<DeviceCard> cards, Func<DeviceCard, bool> sessionOpen)
    {
        var identity = App.Identity;
        if (identity == IntPtr.Zero)
        {
            return;
        }
        var now = DateTimeOffset.UtcNow;
        foreach (var card in cards)
        {
            var key = card.CardKey;
            if (!CardPreviewPolicy.IsEligible(
                    card.IsKnown,
                    card.Kind,
                    !string.IsNullOrEmpty(card.PublicKeyHex),
                    card.IsNearby,
                    card.NeedsUpdate,
                    card.IsLoginScreen,
                    sessionOpen(card)) ||
                _inFlight.Contains(key) ||
                !CardPreviewPolicy.IsDue(_lastAsked.TryGetValue(key, out var last) ? last : null, now))
            {
                continue;
            }
            _lastAsked[key] = now;
            _inFlight.Add(key);
            var host = card.Host;
            var port = card.Port;
            _ = Task.Run(() => Fetch(identity, host, port)).ContinueWith(task =>
            {
                var picture = task.IsCompletedSuccessfully ? task.Result : null;
                _dispatcher.TryEnqueue(() =>
                {
                    _inFlight.Remove(key);
                    if (picture is { } got)
                    {
                        SlotFor(key).Image = QrCodeRenderer.CreateBitmap(got.Pixels, got.Width, got.Height);
                    }
                });
            }, TaskScheduler.Default);
        }
    }

    private static unsafe (byte[] Pixels, int Width, int Height)? Fetch(IntPtr identity, string host, ushort port)
    {
        var hostPtr = NativeStrings.Utf8(host);
        var capacity = CardPreviewPolicy.MaxSide * CardPreviewPolicy.MaxSide * 4;
        var buffer = ArrayPool<byte>.Shared.Rent(capacity);
        try
        {
            var request = new ConnectRequest
            {
                Host = hostPtr,
                PairingCode = IntPtr.Zero,
                Port = port,
                Width = CardPreviewPolicy.Width,
                Height = CardPreviewPolicy.Height,
                Fps = 10,
                BitrateKbps = 1_500,
                Auth = Native.AuthDevice,
                Quality = 0,
                Transport = Native.TransportTcp,
                Codec = Native.CodecH264,
                CodecMask = 0,
            };
            int result;
            uint width;
            uint height;
            fixed (byte* pixels = buffer)
            {
                result = Native.oyna_thumbnail_fetch(
                    &request, identity, pixels, (nuint)capacity, out width, out height);
            }
            if (result != Native.Ok)
            {
                Log.Write("preview", $"no picture from {host}:{port} ({result}): {Native.LastError()}");
                return null;
            }
            if (!CardPreviewPolicy.AcceptsSize(width, height))
            {
                Log.Write("preview", $"picture from {host}:{port} is {width}x{height}; skipped");
                return null;
            }
            var length = checked((int)(width * height * 4));
            var copy = new byte[length];
            Buffer.BlockCopy(buffer, 0, copy, 0, length);
            return (copy, (int)width, (int)height);
        }
        catch (Exception error) when (error is DllNotFoundException or EntryPointNotFoundException)
        {
            Log.Write("preview", $"card pictures unavailable: {error.Message}");
            return null;
        }
        finally
        {
            ArrayPool<byte>.Shared.Return(buffer);
            if (hostPtr != IntPtr.Zero)
            {
                Marshal.FreeHGlobal(hostPtr);
            }
        }
    }
}
