using System.Runtime.CompilerServices;
using System.Runtime.InteropServices;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Media;
using Microsoft.UI.Xaml.Shapes;
using Windows.Graphics;
using Windows.UI;

namespace Oyna.WinUI;

/// <summary>
/// The comparison window for adding a device (F2). The native side sends the
/// six digits and the four-slot emblem; the person compares them with the
/// other screen and answers. On success the host is in this device's trust
/// store, so the next session uses the device identity.
/// </summary>
public sealed partial class PairingWindow : Window
{
    private static readonly Color[] SlotColors =
    [
        Color.FromArgb(255, 0xF9, 0x73, 0x16),
        Color.FromArgb(255, 0xEA, 0xB3, 0x08),
        Color.FromArgb(255, 0x22, 0xC5, 0x5E),
        Color.FromArgb(255, 0x06, 0xB6, 0xD4),
        Color.FromArgb(255, 0x3B, 0x82, 0xF6),
        Color.FromArgb(255, 0xA8, 0x55, 0xF7),
        Color.FromArgb(255, 0xEC, 0x48, 0x99),
        Color.FromArgb(255, 0xEF, 0x44, 0x44),
    ];

    private readonly string _host;
    private readonly ushort _port;
    private readonly string _name;
    private readonly Action<string>? _onPaired;
    private readonly PairingState _state;
    private string _peerName = string.Empty;
    private bool _started;
    private bool _answered;

    /// <param name="name">What the person calls the device; the address when it has no name.</param>
    /// <param name="onPaired">Called with the name the other device gave during the comparison.</param>
    internal PairingWindow(string host, ushort port, string name, Action<string>? onPaired)
    {
        _host = host;
        _port = port;
        _name = string.IsNullOrWhiteSpace(name) ? host : name;
        _onPaired = onPaired;
        InitializeComponent();
        // "Add " starts the title: pair-rig.ps1 finds the window by it.
        Title = $"Add {_name}";
        HeadingText.Text = $"Add {_name}?";
        AppWindow.Resize(new SizeInt32(520, 560));
        _state = new PairingState(this);
        _state.Handle = GCHandle.Alloc(_state);
        Closed += OnClosed;
    }

    internal unsafe void Start()
    {
        if (_started)
        {
            return;
        }
        _started = true;
        PeerText.Text = _name;
        StatusText.Text = $"Asking {_name} to show a code…";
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
            var message = Native.LastError();
            StatusText.Text = $"Couldn't reach {_name}. Make sure Oyna is open on it, then try again.";
            Log.Write("pairing", $"start failed ({error}): {message}");
            ShowClose();
            return;
        }
        _state.Pairing = handle;
        Log.Write("pairing", $"started to {_host}:{_port}");
    }

    [UnmanagedCallersOnly(CallConvs = [typeof(CallConvCdecl)])]
    private static unsafe void OnPairingRequest(
        void* userData,
        byte* peerName,
        byte* digits,
        byte* shapes,
        byte* colors)
    {
        Log.Write("pairing", "request callback");
        var state = PairingState.From(userData);
        if (state is null)
        {
            Log.Write("pairing", "request callback had no state");
            return;
        }
        var peer = Marshal.PtrToStringUTF8((IntPtr)peerName) ?? string.Empty;
        var code = Marshal.PtrToStringUTF8((IntPtr)digits) ?? string.Empty;
        var shapeBytes = new byte[4];
        var colorBytes = new byte[4];
        if (shapes is not null)
        {
            for (var index = 0; index < 4; index++)
            {
                shapeBytes[index] = shapes[index];
            }
        }
        if (colors is not null)
        {
            for (var index = 0; index < 4; index++)
            {
                colorBytes[index] = colors[index];
            }
        }
        state.Window?.DispatcherQueue.TryEnqueue(
            () => state.Window?.ShowComparison(peer, code, shapeBytes, colorBytes));
    }

    [UnmanagedCallersOnly(CallConvs = [typeof(CallConvCdecl)])]
    private static unsafe void OnPairingResult(void* userData, int status, byte* detail)
    {
        Log.Write("pairing", $"result callback status={status}");
        var state = PairingState.From(userData);
        if (state is null)
        {
            Log.Write("pairing", "result callback had no state");
            return;
        }
        var text = detail is null ? string.Empty : Marshal.PtrToStringUTF8((IntPtr)detail) ?? string.Empty;
        var window = state.Window;
        window?.DispatcherQueue.TryEnqueue(() => window?.ShowResult(status, text));
        state.Complete();
    }

    private void ShowComparison(string peer, string digits, byte[] shapes, byte[] colors)
    {
        if (peer.Length > 0)
        {
            _peerName = peer;
        }
        PeerText.Text = peer.Length == 0 ? _name : peer;
        DigitsText.Text = digits.Length == 6 ? $"{digits[..3]} {digits[3..]}" : digits;
        // Plan 15 AX3: the reader hears the code, not just "text".
        AutomationProperties.SetName(DigitsText, $"Code {DigitsText.Text}");
        EmblemHost.Children.Clear();
        EmblemHost.ColumnDefinitions.Clear();
        for (var index = 0; index < 4; index++)
        {
            EmblemHost.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
            var cell = new Viewbox
            {
                Width = 54,
                Height = 54,
                Child = MakeShape(shapes[index], colors[index]),
            };
            Grid.SetColumn(cell, index);
            EmblemHost.Children.Add(cell);
        }
        StatusText.Text = "Same on both screens?";
        AcceptButton.IsEnabled = true;
        RejectButton.IsEnabled = true;
    }

    private static Shape MakeShape(byte shape, byte color)
    {
        Shape element = shape switch
        {
            0 => new Ellipse(),
            1 => new Rectangle(),
            2 => MakePolygon(12, 3, 22, 20, 2, 20),
            3 => MakePolygon(12, 2, 22, 12, 12, 22, 2, 12),
            4 => MakePolygon(12, 2, 22, 9.5, 18, 21, 6, 21, 2, 9.5),
            5 => MakePolygon(7, 3, 17, 3, 22, 12, 17, 21, 7, 21, 2, 12),
            6 => MakePolygon(12, 2, 15, 8.5, 22, 9.3, 16.7, 14.1, 18.2, 21.1, 12, 17.5,
                5.8, 21.1, 7.3, 14.1, 2, 9.3, 9, 8.5),
            _ => MakePolygon(9, 2, 15, 2, 15, 9, 22, 9, 22, 15, 15, 15, 15, 22, 9, 22,
                9, 15, 2, 15, 2, 9, 9, 9),
        };
        element.Fill = new SolidColorBrush(SlotColors[color & 7]);
        element.Stretch = Stretch.Uniform;
        // A bare Ellipse or Rectangle measures to zero inside a Viewbox; give
        // every slot the same 24x24 design box the polygons use.
        element.Width = 24;
        element.Height = 24;
        return element;
    }

    private static Polygon MakePolygon(params double[] points)
    {
        var polygon = new Polygon { Points = new PointCollection() };
        for (var index = 0; index + 1 < points.Length; index += 2)
        {
            polygon.Points.Add(new Windows.Foundation.Point(points[index], points[index + 1]));
        }
        return polygon;
    }

    private void Accept_Click(object sender, RoutedEventArgs e)
    {
        Answer(Native.PairAccept, $"Waiting for {_name}. Windows may ask you to confirm with Windows Hello…");
    }

    private void Reject_Click(object sender, RoutedEventArgs e)
    {
        Answer(Native.PairReject, $"Not added. {_name} was told the codes are different.");
    }

    private void Answer(int choice, string message)
    {
        if (_answered)
        {
            return;
        }
        _answered = true;
        AcceptButton.IsEnabled = false;
        RejectButton.IsEnabled = false;
        StatusText.Text = message;
        if (_state.Pairing != IntPtr.Zero)
        {
            _ = Native.oyna_pairing_answer(_state.Pairing, choice, null);
        }
    }

    private void ShowResult(int status, string detail)
    {
        AcceptButton.IsEnabled = false;
        RejectButton.IsEnabled = false;
        switch (status)
        {
            case Native.PairingPaired:
                StatusText.Text = $"Added. {_name} is now one of your devices.";
                _onPaired?.Invoke(_peerName);
                Log.Write("pairing", $"paired with {_host}:{_port} ({_peerName})");
                break;
            case Native.PairingDeclined:
                StatusText.Text = $"Not added. {_name} said no or the time ran out. Try again.";
                Log.Write("pairing", $"declined: {detail}");
                break;
            default:
                StatusText.Text = $"Couldn't add {_name}. Try again.";
                Log.Write("pairing", $"failed: {detail}");
                break;
        }
        ShowClose();
    }

    private void ShowClose()
    {
        AcceptButton.Visibility = Visibility.Collapsed;
        RejectButton.Visibility = Visibility.Collapsed;
        CloseButton.Visibility = Visibility.Visible;
    }

    private void Close_Click(object sender, RoutedEventArgs e)
    {
        Close();
    }

    private void OnClosed(object sender, WindowEventArgs args)
    {
        if (!_answered)
        {
            _answered = true;
            if (_state.Pairing != IntPtr.Zero)
            {
                _ = Native.oyna_pairing_answer(_state.Pairing, Native.PairReject, null);
            }
        }
        _state.Window = null;
    }

    /// <summary>
    /// The native callbacks outlive the window if the person closes it while
    /// the result is in flight, so the state owns the handle and frees it when
    /// the result arrives.
    /// </summary>
    private sealed class PairingState
    {
        internal PairingState(PairingWindow window)
        {
            Window = window;
        }

        internal PairingWindow? Window { get; set; }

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
