using System.Runtime.CompilerServices;
using System.Runtime.InteropServices;
using Microsoft.UI.Dispatching;
using Microsoft.UI.Xaml;

namespace Oyna.WinUI;

/// <summary>
/// This PC adds a device (F2): runs the native pairing and drives a
/// <see cref="PairingSheet"/>. On success (unless Just This Once) the device is
/// in this PC's trust store as Saved or My Devices.
/// </summary>
internal sealed class ViewerPairing
{
    private readonly string _host;
    private readonly ushort _port;
    private readonly string _name;
    private readonly Action<string, int, bool> _onPaired;
    private readonly PairingSheet _sheet;
    private readonly DispatcherQueue _dispatcher;
    private readonly PairingState _state;
    private string _peerName = string.Empty;

    /// <param name="onPaired">
    /// Called on the UI thread with the name the other device gave, the
    /// <c>Native.PairingPaired*</c> status, and whether the peer chose a lower
    /// tier than requested (<c>oyna_pairing_was_downgraded</c>).
    /// </param>
    internal ViewerPairing(
        string host,
        ushort port,
        string name,
        XamlRoot root,
        int myDevicesCount,
        uint softCap,
        Action<string, int, bool> onPaired)
    {
        _host = host;
        _port = port;
        _name = string.IsNullOrWhiteSpace(name) ? host : name;
        _onPaired = onPaired;
        _dispatcher = DispatcherQueue.GetForCurrentThread();
        _sheet = new PairingSheet(_name)
        {
            XamlRoot = root,
            StaysOpenAfterAnswer = true,
        };
        _sheet.SetMyDevicesInfo(myDevicesCount, softCap);
        _sheet.Answered += OnAnswered;
        _state = new PairingState(this);
        _state.Handle = GCHandle.Alloc(_state);
    }

    internal PairingSheet Sheet => _sheet;

    /// <summary>Starts the native pairing; show <see cref="Sheet"/> right after.</summary>
    internal unsafe void Start()
    {
        _sheet.ShowStatus($"Asking {_name} to show a code…");
        var onRequest = (IntPtr)(delegate* unmanaged[Cdecl]<void*, byte*, byte*, byte*, byte*, void>)&OnPairingRequest;
        var onResult = (IntPtr)(delegate* unmanaged[Cdecl]<void*, int, byte*, void>)&OnPairingResult;
        var handle = Native.oyna_pairing_start(
            App.Identity,
            _host,
            _port,
            onRequest,
            onResult,
            (void*)GCHandle.ToIntPtr(_state.Handle),
            out var error);
        if (handle == IntPtr.Zero)
        {
            Log.Write("pairing", $"start failed ({error}): {Native.LastError()}");
            _sheet.Finish($"Couldn't reach {_name}. Make sure Oyna is open on it, then try again.");
            _state.Complete();
            return;
        }
        _state.Pairing = handle;
        Log.Write("pairing", $"started to {_host}:{_port}");
    }

    private void OnAnswered(int choice, string? code)
    {
        if (_state.Pairing == IntPtr.Zero)
        {
            return;
        }
        var result = Native.oyna_pairing_answer(_state.Pairing, choice, code);
        if (result != Native.Ok)
        {
            Log.Write("pairing", $"answer {choice} not delivered: {Native.LastError()}");
        }
    }

    [UnmanagedCallersOnly(CallConvs = [typeof(CallConvCdecl)])]
    private static unsafe void OnPairingRequest(
        void* userData,
        byte* peerName,
        byte* digits,
        byte* shapes,
        byte* colors)
    {
        var state = PairingState.From(userData);
        var owner = state?.Owner;
        if (owner is null)
        {
            Log.Write("pairing", "request callback had no state");
            return;
        }
        var peer = Marshal.PtrToStringUTF8((IntPtr)peerName) ?? string.Empty;
        var code = Marshal.PtrToStringUTF8((IntPtr)digits) ?? string.Empty;
        var shapeBytes = new byte[4];
        var colorBytes = new byte[4];
        for (var index = 0; index < 4; index++)
        {
            shapeBytes[index] = shapes is null ? (byte)0 : shapes[index];
            colorBytes[index] = colors is null ? (byte)0 : colors[index];
        }
        owner._dispatcher.TryEnqueue(() =>
        {
            if (peer.Length > 0)
            {
                owner._peerName = peer;
            }
            owner._sheet.ShowCode(peer, code, shapeBytes, colorBytes, allowTyping: true);
        });
    }

    [UnmanagedCallersOnly(CallConvs = [typeof(CallConvCdecl)])]
    private static unsafe void OnPairingResult(void* userData, int status, byte* detail)
    {
        var state = PairingState.From(userData);
        if (state is null)
        {
            Log.Write("pairing", "result callback had no state");
            return;
        }
        // Read downgrade flag before Complete() frees the native pairing handle.
        var downgraded = state.Pairing != IntPtr.Zero &&
            Native.oyna_pairing_was_downgraded(state.Pairing) != 0;
        var text = detail is null ? string.Empty : Marshal.PtrToStringUTF8((IntPtr)detail) ?? string.Empty;
        var owner = state.Owner;
        owner?._dispatcher.TryEnqueue(() => owner.ShowResult(status, text, downgraded));
        state.Complete();
    }

    private void ShowResult(int status, string detail, bool downgraded)
    {
        switch (status)
        {
            case Native.PairingPairedMine:
                Log.Write("pairing", $"paired (My Devices) with {_host}:{_port} ({_peerName})");
                _sheet.Finish(Strings.Format("pairing.added_mine", _name));
                _onPaired(_peerName, status, false);
                ScheduleSheetHide(900);
                break;
            case Native.PairingPaired:
                Log.Write("pairing", $"paired (Saved, downgraded={downgraded}) with {_host}:{_port} ({_peerName})");
                _sheet.Finish(downgraded
                    ? Strings.Get("pairing.downgraded_saved")
                    : Strings.Format("pairing.added_saved", _name));
                _onPaired(_peerName, status, downgraded);
                ScheduleSheetHide(downgraded ? 1600 : 900);
                break;
            case Native.PairingPairedOnce:
                Log.Write("pairing", $"paired just this once (downgraded={downgraded}) with {_host}:{_port} ({_peerName})");
                _sheet.Finish(downgraded
                    ? Strings.Get("pairing.downgraded_once")
                    : Strings.Format("pairing.added_once", _name));
                _onPaired(_peerName, status, downgraded);
                ScheduleSheetHide(downgraded ? 1400 : 900);
                break;
            case Native.PairingDeclined:
                Log.Write("pairing", $"declined: {detail}");
                _sheet.Finish($"Not added. {_name} said no or the time ran out. Try again.");
                break;
            default:
                Log.Write("pairing", $"failed: {detail}");
                _sheet.Finish($"Couldn't add {_name}. Try again.");
                break;
        }
    }

    private void ScheduleSheetHide(int milliseconds)
    {
        // Close by itself so the new card's bloom is what the person sees.
        var timer = _dispatcher.CreateTimer();
        timer.Interval = TimeSpan.FromMilliseconds(milliseconds);
        timer.IsRepeating = false;
        timer.Tick += (_, _) => _sheet.Hide();
        timer.Start();
    }

    /// <summary>
    /// The native callbacks can outlive the sheet if the person closes it
    /// while the result is in flight, so the state owns the handle and frees
    /// it when the result arrives.
    /// </summary>
    private sealed class PairingState
    {
        internal PairingState(ViewerPairing owner)
        {
            Owner = owner;
        }

        internal ViewerPairing? Owner { get; set; }

        internal GCHandle Handle { get; set; }

        internal IntPtr Pairing { get; set; }

        internal static unsafe PairingState? From(void* userData)
        {
            return userData is null
                ? null
                : GCHandle.FromIntPtr((IntPtr)userData).Target as PairingState;
        }

        internal void Complete()
        {
            if (Pairing != IntPtr.Zero)
            {
                Native.oyna_pairing_free(Pairing);
                Pairing = IntPtr.Zero;
            }
            if (Handle.IsAllocated)
            {
                Handle.Free();
            }
        }
    }
}
