using System.Runtime.CompilerServices;
using System.Runtime.InteropServices;
using Microsoft.UI.Dispatching;

namespace Oyna.WinUI;

/// <summary>A device this PC knows that takes files, or a screen, right now.</summary>
internal sealed record DropDevice(string KeyHex, string Name, bool IsMine);

/// <summary>
/// Drop for this app: being found, finding others, and the moment itself. It
/// works whether or not this PC is shared. Who may send is decided in Rust on
/// the receiving side; this shows what it is told and passes the hand on.
/// Everything here runs on the UI thread.
/// </summary>
internal sealed class DropCenter : IDisposable
{
    private readonly DispatcherQueue _queue;
    private readonly DropRadio _radio = new();
    private GCHandle _self;
    private IntPtr _drop;
    private bool _receives;
    internal UniversalClipboard Clipboard { get; } = new();

    private DropWindow? _window;
    private DispatcherQueueTimer? _closing;
    /// The Drop to this PC that is on the screen.
    private ulong? _incoming;
    /// Whose screen the question is about, when it is not about files.
    private string? _screenOf;
    private Outgoing? _outgoing;
    /// Looks for the nearest device until the person picks one.
    private DispatcherQueueTimer? _seeking;
    private readonly Dictionary<ulong, TaskCompletionSource<DropFailure?>> _showing = [];

    private sealed class Outgoing
    {
        internal required IReadOnlyList<string> Files { get; init; }

        /// Nobody yet, while the nearest device is still looked for.
        internal string? KeyHex { get; set; }

        internal DropPicture? Picture { get; set; }

        /// The connection, or null before and between them.
        internal ulong? Id { get; set; }

        internal bool Connected { get; set; }

        internal DispatcherQueueTimer? Retry { get; set; }

        internal bool IsReady { get; set; }
    }

    private DropCenter(DispatcherQueue queue, bool receives)
    {
        _queue = queue;
        _receives = receives;
    }

    internal bool Busy => _window is not null || _showing.Count > 0 || _incoming.HasValue || _outgoing is not null;

    /// <summary>Where received files go, with Drop or in a session.</summary>
    internal static string Folder { get; private set; } = DeviceMemory.DefaultDropFolder;

    internal static string SavedMessage => string.Equals(Folder, DeviceMemory.DefaultDropFolder, StringComparison.OrdinalIgnoreCase)
        ? Strings.Get("drop.saved_downloads")
        : Strings.Format("drop.saved", Folder);

    /// <summary>My Devices and Saved that can be reached now, by name.</summary>
    internal IReadOnlyList<DropDevice> Ready { get; private set; } = [];

    internal event Action? ReadyChanged;

    /// <summary>Opens another device's screen: address, port, name. Only after the person's yes.</summary>
    internal event Action<string, ushort, string>? ScreenOpened;

    /// <summary>Files arrived while something else was on the screen.</summary>
    internal event Action? SavedUnseen;

    /// <summary>The Receiving row: My Devices and Saved, or off.</summary>
    internal bool Receives
    {
        get => _receives;
        set
        {
            _receives = value;
            if (!value) Clipboard.SetReceiving(false);
            var result = Native.oyna_drop_set_receiving(_drop, value ? Native.DropKnown : Native.DropOff);
            if (value) Clipboard.SetReceiving(result == Native.Ok);
        }
    }

    /// <summary>Null when Drop can't start; the log says why.</summary>
    internal static unsafe DropCenter? Start(IntPtr identity, IntPtr hwnd, bool receives, string folder)
    {
        Folder = folder;
        var center = new DropCenter(DispatcherQueue.GetForCurrentThread(), receives);
        center._self = GCHandle.Alloc(center);
        center._drop = Native.oyna_drop_start(
            identity, Folder, &OnEvent, (void*)GCHandle.ToIntPtr(center._self), out var error);
        if (center._drop == IntPtr.Zero)
        {
            Log.Write("drop", $"could not start ({error}): {Native.LastError()}");
            center._self.Free();
            return null;
        }
        center.Clipboard.Start(center._drop, hwnd, GCHandle.ToIntPtr(center._self));
        center.Receives = receives;
        return center;
    }

    /// <summary>Before the identity is freed. It can take a moment.</summary>
    public void Dispose()
    {
        if (_drop == IntPtr.Zero)
        {
            return;
        }
        Clipboard.Stop();
        Leave();
        var drop = _drop;
        _drop = IntPtr.Zero;
        Native.oyna_drop_free(drop);
        // No event comes after that.
        _self.Free();
    }

    internal DropDevice? Find(string keyHex) =>
        keyHex.Length == 0
            ? null
            : Ready.FirstOrDefault(device => string.Equals(device.KeyHex, keyHex, StringComparison.OrdinalIgnoreCase));

    /// <summary>The person added, renamed or removed a device.</summary>
    internal void Refresh() => _ = Native.oyna_drop_refresh(_drop);

    /// <summary>The person renamed this PC.</summary>
    internal void Renamed() => Receives = _receives;

    // MARK: Sending

    /// <summary>
    /// Opens the moment with these files in the hand. Without a device they are
    /// for the nearest one. False when another Drop is on the screen.
    /// </summary>
    internal bool Send(IReadOnlyList<string> files, string? keyHex, string name)
    {
        if (files.Count == 0 || (_window is not null && _closing is null))
        {
            return false;
        }
        Clear();
        var outgoing = new Outgoing { Files = files, KeyHex = keyHex };
        _outgoing = outgoing;
        var window = Open(DropSide.Sender, name);
        window.Cue += Sending;
        window.Moved += frame =>
        {
            if (_outgoing?.Id is { } id)
            {
                _ = Native.oyna_drop_send_moved(_drop, id, frame.Through, frame.Offset, frame.Speed);
            }
        };
        window.Chosen += device =>
        {
            // The person's own choice: from now on being near changes nothing.
            StopSeeking();
            Pick(device);
        };
        if (keyHex is not null)
        {
            window.Tell(Strings.Format("drop.looking", name));
        }
        else
        {
            SeekNearest();
        }
        _ = PrepareAsync(outgoing, window);
        return true;
    }

    private async Task PrepareAsync(Outgoing outgoing, DropWindow window)
    {
        var picture = await DropPicture.OfFileAsync(outgoing.Files[0]);
        if (_outgoing != outgoing || _window != window)
        {
            return;
        }
        if (picture is not null)
        {
            outgoing.Picture = picture;
            window.ShowPhoto(picture);
        }
        outgoing.IsReady = true;
        Connect();
    }

    /// <summary>Follows the nearest device until the person takes the photo or picks one.</summary>
    private void SeekNearest()
    {
        _ = Native.oyna_drop_seek(_drop);
        _radio.Listen(Heard);
        var began = DateTime.UtcNow;
        _window?.Tell(Strings.Get("drop.looking_any"));
        _seeking = _queue.CreateTimer();
        _seeking.Interval = TimeSpan.FromMilliseconds(200);
        _seeking.Tick += (_, _) =>
        {
            if (_window is not { IsOver: false } window)
            {
                return;
            }
            if (Nearest() is { } near)
            {
                Pick(near);
                return;
            }
            // The network needs time to show them all.
            if (_outgoing?.KeyHex is not null || DateTime.UtcNow - began < TimeSpan.FromSeconds(1.5))
            {
                return;
            }
            var mine = Ready.Where(device => device.IsMine).ToList();
            if (mine.Count == 1 && Ready.Count == 1)
            {
                Pick(mine[0]);
            }
            else if (Ready.Count == 0)
            {
                window.Tell(Strings.Get("drop.open_any"), Strings.Get("drop.open_there_detail"));
            }
            else if (_radio.Hears && mine.Count > 0)
            {
                window.Tell(Strings.Get("drop.bring_close"), Strings.Get("drop.or_choose"));
            }
            else
            {
                window.Tell(Strings.Get("drop.choose_device"));
            }
        };
        _seeking.Start();
    }

    /// On a Bluetooth thread.
    private unsafe void Heard(byte[] id, short strength)
    {
        _ = _queue.TryEnqueue(() =>
        {
            if (_drop == IntPtr.Zero || id.Length != 16)
            {
                return;
            }
            fixed (byte* bytes = id)
            {
                _ = Native.oyna_drop_heard(_drop, bytes, strength);
            }
        });
    }

    private unsafe DropDevice? Nearest()
    {
        var key = stackalloc byte[32];
        return Native.oyna_drop_nearest(_drop, key) == Native.Ok
            ? Find(Convert.ToHexString(new ReadOnlySpan<byte>(key, 32)))
            : null;
    }

    private void StopSeeking()
    {
        _seeking?.Stop();
        _seeking = null;
        _radio.Stop();
    }

    private void Pick(DropDevice device)
    {
        if (_outgoing is not { } outgoing || _window is not { Phase: DropPhase.Apart or DropPhase.Together } window ||
            string.Equals(outgoing.KeyHex, device.KeyHex, StringComparison.OrdinalIgnoreCase))
        {
            return;
        }
        Disconnect();
        outgoing.KeyHex = device.KeyHex;
        window.IsOver = false;
        window.Peer = device.Name;
        window.Tell(Strings.Format("drop.looking", device.Name));
        window.Act(Native.DropActApart);
        Connect();
    }

    private void Disconnect()
    {
        if (_outgoing is not { } outgoing)
        {
            return;
        }
        outgoing.Retry?.Stop();
        outgoing.Retry = null;
        if (outgoing.Id is { } id)
        {
            _ = Native.oyna_drop_send_cancel(_drop, id);
        }
        outgoing.Id = null;
        outgoing.Connected = false;
    }

    private unsafe void Connect()
    {
        if (_outgoing is not { IsReady: true, Id: null, KeyHex: { } keyHex } outgoing || _window is not { IsOver: false })
        {
            return;
        }
        fixed (byte* key = Convert.FromHexString(keyHex))
        {
            if (Native.oyna_drop_send_start(_drop, key, out var id) == Native.Ok)
            {
                outgoing.Id = id;
                return;
            }
        }
        WaitForIt();
    }

    /// <summary>The other device is not there, or its Oyna is closed.</summary>
    private void WaitForIt()
    {
        if (_outgoing is not { } outgoing || _window is not { IsOver: false } window)
        {
            return;
        }
        outgoing.Retry?.Stop();
        outgoing.Retry = After(1.2, () =>
        {
            if (_outgoing == outgoing && _window == window && !outgoing.Connected)
            {
                window.Tell(Strings.Format("drop.open_there", window.Peer), Strings.Get("drop.open_there_detail"));
                Connect();
            }
        });
    }

    private void Sending(DropCues cues)
    {
        if (_outgoing is not { } outgoing || _window is not { } window)
        {
            return;
        }
        if (cues.HasFlag(DropCues.Meet))
        {
            window.Tell(Strings.Get("drop.push"), Strings.Format("drop.to", window.Peer));
        }
        if (cues.HasFlag(DropCues.Send))
        {
            StopSeeking();
            window.Tell(Strings.Get("drop.sending"));
            if (outgoing.Id is not { } id)
            {
                Stopped(DropFailure.Unreachable);
            }
            else if (SendFiles(id, outgoing.Files) != Native.Ok)
            {
                Log.Write("drop", $"the files were not offered: {Native.LastError()}");
                Disconnect();
                Stopped(DropFailure.BadFiles);
            }
        }
        if (cues.HasFlag(DropCues.Saved))
        {
            window.Tell(Strings.Format("drop.saved_on", window.Peer));
            Finish(2.2);
        }
    }

    private unsafe int SendFiles(ulong id, IReadOnlyList<string> files)
    {
        var paths = new IntPtr[files.Count];
        try
        {
            for (var index = 0; index < paths.Length; index++)
            {
                paths[index] = Marshal.StringToCoTaskMemUTF8(files[index]);
            }
            fixed (IntPtr* list = paths)
            {
                return Native.oyna_drop_send_files(_drop, id, list, (uint)paths.Length);
            }
        }
        finally
        {
            foreach (var path in paths)
            {
                Marshal.FreeCoTaskMem(path);
            }
        }
    }

    private unsafe void SayWhatIsComing(ulong id, Outgoing outgoing)
    {
        var count = (ushort)Math.Min(outgoing.Files.Count, ushort.MaxValue);
        fixed (byte* grid = outgoing.Picture?.Grid)
        {
            _ = Native.oyna_drop_send_near(_drop, id, DropContent.Of(outgoing.Files), count, grid);
        }
        if (outgoing.Picture is { Preview.Length: > 0 } picture)
        {
            fixed (byte* jpeg = picture.Preview)
            {
                _ = Native.oyna_drop_send_preview(_drop, id, jpeg, (nuint)picture.Preview.Length);
            }
        }
    }

    private void Stopped(DropFailure reason)
    {
        if (_window is not { } window)
        {
            return;
        }
        var sent = window.Phase is DropPhase.Flying or DropPhase.Landed;
        window.Share = 0;
        window.Act(Native.DropActFailed);
        if (reason is DropFailure.Unreachable or DropFailure.Stopped or DropFailure.Cancelled)
        {
            if (sent)
            {
                window.Tell(Strings.Get("drop.not_arrived"), Strings.Format("drop.again", window.Peer));
            }
            WaitForIt();
            return;
        }
        StopSeeking();
        window.Tell(
            reason switch
            {
                DropFailure.BadFiles => Strings.Get("drop.bad_files"),
                DropFailure.Declined => Strings.Format("drop.said_no", window.Peer),
                DropFailure.NotAllowed => Strings.Format("drop.not_allowed", window.Peer),
                DropFailure.Busy => Strings.Format("drop.busy", window.Peer),
                DropFailure.TooLarge => Strings.Format("drop.too_large", window.Peer),
                _ => Strings.Format("drop.no_space", window.Peer),
            },
            reason == DropFailure.Busy ? Strings.Get("drop.busy_detail") : string.Empty);
        window.IsOver = true;
    }

    // MARK: Showing this PC's screen

    /// <summary>
    /// Asks <paramref name="device"/> to open this PC's screen, which is already
    /// shared on <paramref name="port"/>. Null means the person there said yes.
    /// </summary>
    internal async Task<DropFailure?> ShowScreenAsync(DropDevice device, ushort port, CancellationToken stop)
    {
        if (Ask(device, port) is not { } id)
        {
            return DropFailure.Unreachable;
        }
        var answer = new TaskCompletionSource<DropFailure?>(TaskCreationOptions.RunContinuationsAsynchronously);
        _showing[id] = answer;
        using var cancelled = stop.Register(() => _ = Native.oyna_drop_send_cancel(_drop, id));
        try
        {
            return await answer.Task;
        }
        finally
        {
            _showing.Remove(id);
        }
    }

    private unsafe ulong? Ask(DropDevice device, ushort port)
    {
        fixed (byte* key = Convert.FromHexString(device.KeyHex))
        {
            if (Native.oyna_drop_send_start(_drop, key, out var id) != Native.Ok)
            {
                return null;
            }
            _ = Native.oyna_drop_send_show(_drop, id, port);
            return id;
        }
    }

    // MARK: Events

    private sealed record Told(
        DropEventKind Kind, ulong Id, ulong Done, ulong Total, string KeyHex, string Peer, string Text, byte[] Data,
        int Value, float Through, float Offset, float Speed, ushort Count, ushort Port, bool Ask, bool Risky);

    [UnmanagedCallersOnly(CallConvs = [typeof(CallConvCdecl)])]
    private static unsafe void OnEvent(void* userData, DropEventData* told)
    {
        try
        {
            if (GCHandle.FromIntPtr((IntPtr)userData).Target is not DropCenter center)
            {
                return;
            }
            var copy = new Told(
                told->Kind, told->Id, told->Done, told->Total,
                told->PeerKey == null ? string.Empty : Convert.ToHexString(new ReadOnlySpan<byte>(told->PeerKey, 32)),
                NativeStrings.FromUtf8((IntPtr)told->PeerName),
                NativeStrings.FromUtf8((IntPtr)told->Text),
                told->Data == null ? [] : new ReadOnlySpan<byte>(told->Data, (int)told->DataLength).ToArray(),
                told->Value, told->Through, told->Offset, told->Speed, told->Count, told->Port,
                told->Ask != 0, told->Risky != 0);
            // The queue keeps the order.
            _ = center._queue.TryEnqueue(() => center.Handle(copy));
        }
        catch (Exception error)
        {
            Log.Write("drop", $"an event was lost: {error}");
        }
    }

    private void Handle(Told told)
    {
        if (_drop == IntPtr.Zero)
        {
            return;
        }
        if (told.Kind == DropEventKind.Ready)
        {
            ReadReady();
        }
        else if (told.Kind >= DropEventKind.Connected)
        {
            FromHere(told);
        }
        else
        {
            ToHere(told);
        }
    }

    private unsafe void ReadReady()
    {
        var ready = new List<DropDevice>();
        var key = stackalloc byte[32];
        var name = stackalloc byte[256];
        for (uint index = 0;
             Native.oyna_drop_ready_at(_drop, index, key, name, 256, out var kind, out _) == Native.Ok;
             index++)
        {
            ready.Add(new DropDevice(
                Convert.ToHexString(new ReadOnlySpan<byte>(key, 32)),
                NativeStrings.FromUtf8((IntPtr)name),
                kind == Native.DropPeerMine));
        }
        Ready = ready;
        ReadyChanged?.Invoke();
        _window?.DevicesChanged();
        if (_outgoing is { Connected: false })
        {
            Connect();
        }
    }

    private void FromHere(Told told)
    {
        if (_showing.TryGetValue(told.Id, out var answer))
        {
            if (told.Kind == DropEventKind.Sent)
            {
                answer.TrySetResult(null);
            }
            else if (told.Kind == DropEventKind.Failed)
            {
                answer.TrySetResult((DropFailure)told.Value);
            }
            return;
        }
        // Events of a connection that was given up are late.
        if (_window is not { } window || _outgoing is not { } outgoing || outgoing.Id != told.Id)
        {
            return;
        }
        switch (told.Kind)
        {
            case DropEventKind.Connected:
                outgoing.Connected = true;
                outgoing.Retry?.Stop();
                window.Peer = Find(told.KeyHex)?.Name ?? told.Peer;
                SayWhatIsComing(told.Id, outgoing);
                window.Act(Native.DropActNear);
                break;
            case DropEventKind.Sending:
                window.Share = Part(told);
                break;
            case DropEventKind.Sent:
                outgoing.Id = null;
                window.Share = 1;
                window.Act(Native.DropActSaved);
                break;
            case DropEventKind.Failed:
                outgoing.Id = null;
                outgoing.Connected = false;
                Stopped((DropFailure)told.Value);
                break;
            default:
                break;
        }
    }

    private static double Part(Told told) => told.Done / (double)Math.Max(told.Total, 1);

    // MARK: Receiving

    private void ToHere(Told told)
    {
        switch (told.Kind)
        {
            case DropEventKind.Saved:
                // Also for one that came while something else was on the screen.
                _ = SavedAsync(told.Text.Split('\n'), _incoming == told.Id ? _window : null);
                return;
            case DropEventKind.Near:
                if (ShowIncoming(told) is { } near)
                {
                    if (told.Data.Length == Native.DropGridSide * Native.DropGridSide * 3)
                    {
                        near.ShowPhoto(DropPixels.FromGrid(told.Data), Native.DropGridSide, Native.DropGridSide);
                    }
                    near.Act(Native.DropActNear);
                }
                return;
            case DropEventKind.Offer:
                if (ShowIncoming(told) is { } offered)
                {
                    if (!told.Ask)
                    {
                        offered.Act(Native.DropActOffered);
                        return;
                    }
                    offered.Asks = true;
                    offered.Act(Native.DropActNear);
                    offered.Tell(
                        told.Count == 1
                            ? Strings.Format("drop.wants_one", offered.Peer)
                            : Strings.Format("drop.wants_many", offered.Peer, told.Count),
                        told.Risky ? Strings.Get("drop.risky") : string.Empty);
                }
                return;
            case DropEventKind.Show:
                if (ShowIncoming(told) is not { } shows)
                {
                    _ = Native.oyna_drop_answer(_drop, told.Id, 0);
                    return;
                }
                _screenOf = shows.Peer;
                shows.Asks = true;
                shows.Act(Native.DropActNear);
                shows.Tell(Strings.Format("show.wants", shows.Peer));
                return;
            case DropEventKind.Open:
                if (_incoming == told.Id && _screenOf is { } peer)
                {
                    Clear();
                    ScreenOpened?.Invoke(told.Text, told.Port, peer);
                }
                return;
            default:
                if (_incoming == told.Id && _window is { } window)
                {
                    Follow(told, window);
                }
                return;
        }
    }

    private void Follow(Told told, DropWindow window)
    {
        switch (told.Kind)
        {
            case DropEventKind.Gone:
                window.Act(Native.DropActApart);
                Finish(0.7);
                break;
            case DropEventKind.Moved:
                window.PeerMoved(told.Through, told.Offset, told.Speed);
                break;
            case DropEventKind.Preview:
                _ = ShowPreviewAsync(told.Data, window);
                break;
            case DropEventKind.Progress:
                window.Share = Part(told);
                window.Act(Native.DropActReceived, (float)window.Share);
                break;
            case DropEventKind.Ended:
                window.Asks = false;
                window.Share = 0;
                var began = window.Phase is DropPhase.Flying or DropPhase.Landed;
                window.Act(Native.DropActFailed);
                var quiet = !began || (DropEnd)told.Value is DropEnd.SenderCancelled or DropEnd.Declined;
                window.Tell(quiet ? string.Empty : Strings.Get("drop.not_arrived"));
                Finish(quiet ? 0.7 : 2.2);
                break;
            default:
                break;
        }
    }

    private async Task ShowPreviewAsync(byte[] jpeg, DropWindow window)
    {
        if (await DropPicture.OfJpegAsync(jpeg) is { } picture && _window == window && window.Phase != DropPhase.Landed)
        {
            window.ShowPhoto(picture);
        }
    }

    /// <summary>The window of this Drop, opened when there is room; otherwise null.</summary>
    private DropWindow? ShowIncoming(Told told)
    {
        if (_incoming == told.Id && _window is { } shown)
        {
            _closing?.Stop();
            _closing = null;
            return shown;
        }
        if (_window is not null && _closing is null)
        {
            return null;
        }
        Clear();
        _incoming = told.Id;
        var name = Find(told.KeyHex)?.Name ?? told.Peer;
        var window = Open(DropSide.Receiver, name);
        window.Answered += Answer;
        window.Tell(Strings.Format("drop.from", name));
        return window;
    }

    private void Answer(bool yes)
    {
        if (_incoming is not { } incoming || _window is not { } window)
        {
            return;
        }
        window.Asks = false;
        _ = Native.oyna_drop_answer(_drop, incoming, yes ? 1 : 0);
        // A screen has nothing to catch: it opens as soon as Rust says so.
        if (yes && _screenOf is null)
        {
            window.Tell(Strings.Format("drop.from", window.Peer));
            window.Act(Native.DropActOffered);
        }
    }

    private async Task SavedAsync(string[] names, DropWindow? window)
    {
        Log.Write("drop", $"{names.Length} files saved");
        if (window is null)
        {
            SavedUnseen?.Invoke();
            return;
        }
        window.Cue += cues =>
        {
            if (cues.HasFlag(DropCues.Saved))
            {
                window.Tell(SavedMessage, Strings.Format("drop.from", window.Peer));
                Finish(3);
            }
        };
        var picture = await DropPicture.OfSavedAsync(Path.Combine(Folder, names[0]));
        if (_window == window)
        {
            if (picture is not null)
            {
                window.ShowPhoto(picture);
            }
            window.Share = 1;
            window.Act(Native.DropActSaved);
        }
    }

    // MARK: The moment

    private DropWindow Open(DropSide side, string peer)
    {
        var window = new DropWindow(side) { Devices = () => Ready, Peer = peer };
        window.Left += Leave;
        _window = window;
        window.Open();
        return window;
    }

    private void Finish(double seconds)
    {
        _closing?.Stop();
        _closing = After(seconds, Clear);
    }

    private DispatcherQueueTimer After(double seconds, Action then)
    {
        var timer = _queue.CreateTimer();
        timer.Interval = TimeSpan.FromSeconds(seconds);
        timer.IsRepeating = false;
        timer.Tick += (_, _) => then();
        timer.Start();
        return timer;
    }

    /// <summary>The person closed the window.</summary>
    private void Leave()
    {
        if (_incoming is { } incoming)
        {
            _ = Native.oyna_drop_cancel(_drop, incoming);
        }
        Clear();
    }

    private void Clear()
    {
        _closing?.Stop();
        _closing = null;
        StopSeeking();
        Disconnect();
        _outgoing = null;
        _incoming = null;
        _screenOf = null;
        var window = _window;
        _window = null;
        window?.CloseForGood();
    }
}
