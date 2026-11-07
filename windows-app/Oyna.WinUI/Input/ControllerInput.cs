// The Windows controller adapter (Phase 3 plan 05 M4).
//
// `Windows.Gaming.Input` is the API: it reports every pad in the Xbox layout,
// hot-plugs through `GamepadAdded`/`GamepadRemoved`, and exposes vibration. This
// file is the only place that touches it; the rules live in `ControllerMapping`
// and the mapping itself lives in the DLL.
//
// Polling, not events: `Gamepad.GetCurrentReading` is the only way to read a
// pad, and a 4 ms tick is well above the 125 Hz an Xbox pad reports at, so no
// report is missed and the DLL's coalescing sees a steady stream.

using Windows.Gaming.Input;

namespace Oyna.WinUI.Input;

/// One physical pad this viewer is forwarding.
internal sealed class ControllerPad
{
    public required Gamepad Gamepad { get; init; }

    /// This viewer's own pad index, 0-7.
    public required byte Index { get; init; }

    /// The pad kind the DLL needs for its A/B swap.
    public required byte Kind { get; init; }

    /// The name the host shows in its device list.
    public required string Name { get; init; }
}

/// Watches the machine's pads and forwards them to one session.
internal sealed class ControllerInput : IDisposable
{
    /// How often a pad is read. Above the 125 Hz an Xbox pad reports at.
    private static readonly TimeSpan PollInterval = TimeSpan.FromMilliseconds(4);

    private readonly Func<IntPtr> _session;
    private readonly Action<string> _log;
    private readonly List<ControllerPad> _pads = [];
    // `System.Threading.Lock` is .NET 9; this project targets net8.0.
    private readonly object _gate = new();
    private readonly CancellationTokenSource _stop = new();
    private Task? _loop;

    /// Creates the adapter. `session` returns the live session handle, which is
    /// null until the connection completes and again after it ends.
    public ControllerInput(Func<IntPtr> session, Action<string> log)
    {
        _session = session;
        _log = log;
    }

    /// Starts watching. Pads already plugged in are attached at once.
    public void Start()
    {
        Gamepad.GamepadAdded += OnAdded;
        Gamepad.GamepadRemoved += OnRemoved;
        foreach (var gamepad in Gamepad.Gamepads)
        {
            Attach(gamepad);
        }
        _loop = Task.Run(() => PollAsync(_stop.Token));
    }

    /// Stops watching and detaches every pad, so the host never keeps a button
    /// held for a viewer that went away.
    public void Dispose()
    {
        Gamepad.GamepadAdded -= OnAdded;
        Gamepad.GamepadRemoved -= OnRemoved;
        _stop.Cancel();
        try
        {
            _loop?.Wait(TimeSpan.FromSeconds(1));
        }
        catch (AggregateException)
        {
            // The loop only throws on cancellation, which is what we asked for.
        }
        _stop.Dispose();
        List<ControllerPad> pads;
        lock (_gate)
        {
            pads = [.. _pads];
            _pads.Clear();
        }
        foreach (var pad in pads)
        {
            Detach(pad);
        }
    }

    /// Applies one rumble command from the host to the physical pad.
    ///
    /// `low` is the large motor and `high` the small one, both `0..=65535`.
    /// A pad that is no longer attached is ignored: the host's ttl ends the
    /// motors anyway, so a lost stop cannot leave one buzzing.
    public void Rumble(byte index, ushort low, ushort high)
    {
        ControllerPad? pad;
        lock (_gate)
        {
            pad = _pads.Find(candidate => candidate.Index == index);
        }
        if (pad is null)
        {
            return;
        }
        try
        {
            pad.Gamepad.Vibration = new GamepadVibration
            {
                LeftMotor = low / 65535.0,
                RightMotor = high / 65535.0,
                LeftTrigger = 0.0,
                RightTrigger = 0.0,
            };
        }
        catch (Exception error) when (error is InvalidOperationException or ArgumentException)
        {
            // The pad was unplugged between the lookup and the write.
            _log($"rumble to pad {index} failed: {error.Message}");
        }
    }

    private void OnAdded(object? sender, Gamepad gamepad) => Attach(gamepad);

    private void OnRemoved(object? sender, Gamepad gamepad)
    {
        ControllerPad? removed;
        lock (_gate)
        {
            removed = _pads.Find(candidate => ReferenceEquals(candidate.Gamepad, gamepad));
            if (removed is not null)
            {
                _pads.Remove(removed);
            }
        }
        if (removed is not null)
        {
            Detach(removed);
        }
    }

    private void Attach(Gamepad gamepad)
    {
        var session = _session();
        if (session == IntPtr.Zero)
        {
            // No session yet: `Start` runs again on the next connect, and the
            // pad is picked up then.
            return;
        }
        byte index;
        lock (_gate)
        {
            if (_pads.Exists(candidate => ReferenceEquals(candidate.Gamepad, gamepad)))
            {
                return;
            }
            // The lowest free index, so a pad that reconnects keeps its slot
            // when nothing else took it.
            index = 0;
            while (_pads.Exists(candidate => candidate.Index == index))
            {
                index++;
            }
            if (index >= 8)
            {
                _log("a controller was ignored: this viewer already has eight pads");
                return;
            }
        }
        // `Windows.Gaming.Input.Gamepad` reports every pad in the Xbox layout,
        // so the kind is Xbox by construction: the physical bottom button is
        // `GamepadButtons.A` whatever the pad's own labels say. A pad's real
        // kind (for its labels) needs `RawGameController`, which is a follow-up.
        const byte kind = PadKinds.Xbox;
        const string name = "Controller";
        var result = Native.oyna_session_attach_pad(session, index, kind, name);
        if (result != Native.Ok)
        {
            _log($"could not attach {name}: {Native.LastError()}");
            return;
        }
        lock (_gate)
        {
            _pads.Add(new ControllerPad
            {
                Gamepad = gamepad,
                Index = index,
                Kind = kind,
                Name = name,
            });
        }
        _log($"controller {index} attached: {name}");
    }

    private void Detach(ControllerPad pad)
    {
        var session = _session();
        if (session != IntPtr.Zero)
        {
            Native.oyna_session_detach_pad(session, pad.Index);
        }
        try
        {
            pad.Gamepad.Vibration = default;
        }
        catch (Exception error) when (error is InvalidOperationException or ArgumentException)
        {
            // Already gone; nothing to stop.
            _log($"stopping pad {pad.Index} failed: {error.Message}");
        }
        _log($"controller {pad.Index} detached: {pad.Name}");
    }

    private async Task PollAsync(CancellationToken token)
    {
        using var timer = new PeriodicTimer(PollInterval);
        try
        {
            while (await timer.WaitForNextTickAsync(token).ConfigureAwait(false))
            {
                var session = _session();
                if (session == IntPtr.Zero)
                {
                    continue;
                }
                ControllerPad[] pads;
                lock (_gate)
                {
                    pads = [.. _pads];
                }
                foreach (var pad in pads)
                {
                    GamepadReading reading;
                    try
                    {
                        reading = pad.Gamepad.GetCurrentReading();
                    }
                    catch (Exception error) when (error is InvalidOperationException or ArgumentException)
                    {
                        // Unplugged between the snapshot and the read; the
                        // removal event detaches it.
                        continue;
                    }
                    var value = ControllerMapping.Reading(
                        ButtonsFor(reading.Buttons),
                        reading.LeftTrigger,
                        reading.RightTrigger,
                        reading.LeftThumbstickX,
                        reading.LeftThumbstickY,
                        reading.RightThumbstickX,
                        reading.RightThumbstickY);
                    Native.oyna_session_update_pad_raw(
                        session,
                        pad.Index,
                        pad.Kind,
                        value.Buttons,
                        value.LeftTrigger,
                        value.RightTrigger,
                        value.LeftStickX,
                        value.LeftStickY,
                        value.RightStickX,
                        value.RightStickY);
                }
            }
        }
        catch (OperationCanceledException)
        {
            // Disposed.
        }
    }

    /// The protocol's button bits for what Windows reports.
    ///
    /// `Windows.Gaming.Input` reports every pad in the Xbox layout, so A is the
    /// bottom button on all of them; the DLL's Nintendo swap is what makes a
    /// Switch pad's labels right.
    internal static uint ButtonsFor(GamepadButtons buttons)
    {
        uint mask = 0;
        if (buttons.HasFlag(GamepadButtons.DPadUp))
        {
            mask |= PadButtons.DpadUp;
        }
        if (buttons.HasFlag(GamepadButtons.DPadDown))
        {
            mask |= PadButtons.DpadDown;
        }
        if (buttons.HasFlag(GamepadButtons.DPadLeft))
        {
            mask |= PadButtons.DpadLeft;
        }
        if (buttons.HasFlag(GamepadButtons.DPadRight))
        {
            mask |= PadButtons.DpadRight;
        }
        if (buttons.HasFlag(GamepadButtons.Menu))
        {
            mask |= PadButtons.Start;
        }
        if (buttons.HasFlag(GamepadButtons.View))
        {
            mask |= PadButtons.Back;
        }
        if (buttons.HasFlag(GamepadButtons.LeftThumbstick))
        {
            mask |= PadButtons.LeftThumb;
        }
        if (buttons.HasFlag(GamepadButtons.RightThumbstick))
        {
            mask |= PadButtons.RightThumb;
        }
        if (buttons.HasFlag(GamepadButtons.LeftShoulder))
        {
            mask |= PadButtons.LeftShoulder;
        }
        if (buttons.HasFlag(GamepadButtons.RightShoulder))
        {
            mask |= PadButtons.RightShoulder;
        }
        if (buttons.HasFlag(GamepadButtons.A))
        {
            mask |= PadButtons.A;
        }
        if (buttons.HasFlag(GamepadButtons.B))
        {
            mask |= PadButtons.B;
        }
        if (buttons.HasFlag(GamepadButtons.X))
        {
            mask |= PadButtons.X;
        }
        if (buttons.HasFlag(GamepadButtons.Y))
        {
            mask |= PadButtons.Y;
        }
        if (buttons.HasFlag(GamepadButtons.Paddle1))
        {
            mask |= PadButtons.Paddle1;
        }
        if (buttons.HasFlag(GamepadButtons.Paddle2))
        {
            mask |= PadButtons.Paddle2;
        }
        if (buttons.HasFlag(GamepadButtons.Paddle3))
        {
            mask |= PadButtons.Paddle3;
        }
        if (buttons.HasFlag(GamepadButtons.Paddle4))
        {
            mask |= PadButtons.Paddle4;
        }
        return mask;
    }
}
