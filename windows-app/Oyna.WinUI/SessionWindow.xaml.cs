using System.Runtime.CompilerServices;
using System.Runtime.InteropServices;
using Microsoft.UI.Windowing;
using Microsoft.UI.Xaml;
using Windows.ApplicationModel.DataTransfer;
using Windows.Graphics;

namespace Oyna.WinUI;

/// <summary>
/// One remote session: the Rust viewer owns the socket, and the native
/// presenter draws into a popup anchored to this window's client area. The
/// popup is also what receives pointer and keyboard input, so the C# side only
/// has to lay it out.
/// </summary>
public sealed partial class SessionWindow : Window
{
    private const int TopBarHeight = 36;

    private readonly SessionOptions _options;
    private readonly object _presenterGate = new();
    private readonly AudioPlayer _audio = new();
    private readonly DispatcherTimer _metricsTimer;
    private GCHandle _self;
    private IntPtr _session;
    private IntPtr _presenter;
    private StreamInfo _info;
    private bool _hasInfo;
    private bool _started;
    private bool _closeWhenClosed;
    private int _stopped;
    private ulong _lastPresented;

    internal SessionWindow(SessionOptions options)
    {
        _options = options;
        InitializeComponent();
        Title = $"Oyna — {options.Host}:{options.Port}";
        AppWindow.Resize(new SizeInt32(1280, 800));
        AppWindow.Changed += OnAppWindowChanged;
        Closed += OnClosed;

        _metricsTimer = new DispatcherTimer { Interval = TimeSpan.FromSeconds(1) };
        _metricsTimer.Tick += (_, _) => UpdateMetrics();
    }

    internal unsafe void Start()
    {
        if (_started)
        {
            return;
        }
        _started = true;
        _stopped = 0;
        _self = GCHandle.Alloc(this);

        var host = NativeStrings.Utf8(_options.Host);
        var code = NativeStrings.Utf8(_options.PairingCode);
        try
        {
            var request = new ConnectRequest
            {
                Host = host,
                PairingCode = code,
                Port = _options.Port,
                Width = _options.Width,
                Height = _options.Height,
                Fps = _options.Fps,
                BitrateKbps = _options.BitrateKbps,
                Auth = _options.Auth,
                Quality = 0,
                Transport = Native.TransportUdp,
                Codec = _options.Codec,
                CodecMask = _options.CodecMask,
            };
            var callbacks = new SessionCallbacks
            {
                OnState = (delegate* unmanaged[Cdecl]<void*, int, byte*, void>)&OnState,
                OnInfo = (delegate* unmanaged[Cdecl]<void*, StreamInfo*, void>)&OnInfo,
                OnVideo = (delegate* unmanaged[Cdecl]<void*, AccessUnit*, void>)&OnVideo,
                OnAudio = (delegate* unmanaged[Cdecl]<void*, AudioPacket*, void>)&OnAudio,
                OnClipboard = (delegate* unmanaged[Cdecl]<void*, byte*, void>)&OnClipboard,
                OnNotice = (delegate* unmanaged[Cdecl]<void*, byte*, void>)&OnNotice,
                UserData = (void*)GCHandle.ToIntPtr(_self),
            };
            _session = Native.oyna_session_connect(&request, App.Identity, &callbacks, out var error);
            if (_session == IntPtr.Zero)
            {
                var message = Native.LastError();
                MetricsText.Text = $"Could not connect: {message}";
                HintText.Text = message;
                HintText.Visibility = Visibility.Visible;
                Log.Write("session", $"connect to {_options.Host}:{_options.Port} failed ({error}): {message}");
                FreeHandle();
                return;
            }
            _ = _audio.StartAsync();
            Log.Write(
                "session",
                $"connecting to {_options.Host}:{_options.Port} auth={_options.Auth} " +
                $"{_options.Width}x{_options.Height}@{_options.Fps}");
            _metricsTimer.Start();
            MetricsText.Text = "Connecting…";
        }
        finally
        {
            Marshal.FreeHGlobal(host);
            Marshal.FreeHGlobal(code);
        }
    }

    private void Disconnect_Click(object sender, RoutedEventArgs e)
    {
        if (_session == IntPtr.Zero)
        {
            Close();
            return;
        }
        _closeWhenClosed = true;
        MetricsText.Text = "Disconnecting…";
        _ = Native.oyna_session_disconnect(_session);
    }

    private void OnAppWindowChanged(AppWindow sender, AppWindowChangedEventArgs args)
    {
        if (args.DidSizeChange || args.DidPositionChange)
        {
            UpdatePresenterRect();
        }
    }

    private void UpdateMetrics()
    {
        if (_session == IntPtr.Zero)
        {
            return;
        }
        if (Native.oyna_session_metrics(_session, out var metrics) != Native.Ok)
        {
            return;
        }

        PresenterStats stats = default;
        lock (_presenterGate)
        {
            if (_presenter != IntPtr.Zero)
            {
                _ = Native.oyna_presenter_stats(_presenter, out stats);
            }
        }

        var codec = _info.Codec switch
        {
            Native.CodecH264 => "H.264",
            Native.CodecHevc => "HEVC",
            Native.CodecAv1 => "AV1",
            _ => "video",
        };
        var transport = (_info.Encrypted, _info.Transport) switch
        {
            (1, Native.TransportUdp) => "TLS + UDP",
            (1, _) => "TLS",
            (0, Native.TransportUdp) => "UDP",
            _ => "TCP",
        };
        var presentedFps = 0.0;
        if (stats.Presented > _lastPresented)
        {
            presentedFps = stats.Presented - _lastPresented;
        }
        _lastPresented = stats.Presented;
        var display = _hasInfo ? $"{_info.Width}×{_info.Height} · {_info.Fps} fps · " : string.Empty;
        MetricsText.Text =
            $"{display}{codec} · {transport} · {metrics.RttMs:0} ms" +
            $" · {metrics.PacketLossPct:0.0}% loss · {presentedFps:0} fps presented" +
            (_audio.IsRunning ? " · audio 48 kHz" : string.Empty) +
            (stats.Failures > 0 ? $" · {stats.Failures} decode errors" : string.Empty);
    }

    private void HandleState(int state, string detail)
    {
        switch (state)
        {
            case Native.StateStreaming:
                HintText.Visibility = Visibility.Collapsed;
                // Ask for PCM; the C# player is a 16-bit 48 kHz stereo sink.
                _ = Native.oyna_session_set_audio(_session, 1, 0);
                break;
            case Native.StateFailed:
                Log.Write("session", $"failed: {detail}");
                MetricsText.Text = string.IsNullOrEmpty(detail) ? "The connection failed." : detail;
                HintText.Text = MetricsText.Text;
                HintText.Visibility = Visibility.Visible;
                Cleanup();
                break;
            case Native.StateClosed:
                Log.Write("session", "closed");
                MetricsText.Text = "Disconnected.";
                Cleanup();
                if (_closeWhenClosed)
                {
                    Close();
                }
                break;
            default:
                break;
        }
    }

    private void HandleInfo(StreamInfo info)
    {
        _info = info;
        _hasInfo = true;
        Log.Write(
            "session",
            $"stream {info.Width}x{info.Height}@{info.Fps} codec={info.Codec} " +
            $"transport={info.Transport} encrypted={info.Encrypted} input_space={info.InputSpace}");
        ResizeToStream(info);
        EnsurePresenter();
    }

    private void ResizeToStream(StreamInfo info)
    {
        try
        {
            var area = DisplayArea.GetFromWindowId(AppWindow.Id, DisplayAreaFallback.Primary).WorkArea;
            var maxWidth = Math.Max(480, area.Width - 80);
            var maxHeight = Math.Max(280, area.Height - 120 - TopBarHeight);
            var width = Math.Clamp((int)info.Width, 320, maxWidth);
            var height = Math.Clamp((int)info.Height, 200, maxHeight);
            AppWindow.ResizeClient(new SizeInt32(width, height + TopBarHeight));
        }
        catch (Exception error)
        {
            Log.Write("session", $"could not size the window to the stream: {error.Message}");
        }
    }

    private void EnsurePresenter()
    {
        if (!_hasInfo)
        {
            return;
        }
        if (Native.oyna_presenter_supported() == 0)
        {
            MetricsText.Text = "This build has no native video presenter.";
            return;
        }

        if (!Win32.GetClientRect(WinRT.Interop.WindowNative.GetWindowHandle(this), out var rect))
        {
            return;
        }
        var width = Math.Max(2, rect.Width);
        var height = Math.Max(2, rect.Height - TopBarHeight);

        lock (_presenterGate)
        {
            if (_presenter != IntPtr.Zero)
            {
                _ = Native.oyna_presenter_configure(
                    _presenter,
                    _info.Codec,
                    _info.Width,
                    _info.Height,
                    _info.Fps);
                _ = Native.oyna_presenter_set_frame(_presenter, 0, TopBarHeight, width, height);
                return;
            }

            var presenter = Native.oyna_presenter_create(
                WinRT.Interop.WindowNative.GetWindowHandle(this),
                0,
                TopBarHeight,
                width,
                height,
                _info.Codec,
                _info.Width,
                _info.Height,
                _info.Fps);
            if (presenter == IntPtr.Zero)
            {
                var message = Native.LastError();
                MetricsText.Text = $"Video could not start: {message}";
                HintText.Text = MetricsText.Text;
                HintText.Visibility = Visibility.Visible;
                Log.Write("presenter", $"create failed: {message}");
                return;
            }
            _presenter = presenter;
            Native.oyna_presenter_bind_session(presenter, _session);
            HintText.Visibility = Visibility.Collapsed;
        }
    }

    private void UpdatePresenterRect()
    {
        if (_presenter == IntPtr.Zero)
        {
            return;
        }
        if (!Win32.GetClientRect(WinRT.Interop.WindowNative.GetWindowHandle(this), out var rect))
        {
            return;
        }
        lock (_presenterGate)
        {
            if (_presenter != IntPtr.Zero)
            {
                _ = Native.oyna_presenter_set_frame(
                    _presenter,
                    0,
                    TopBarHeight,
                    Math.Max(2, rect.Width),
                    Math.Max(2, rect.Height - TopBarHeight));
            }
        }
    }

    private void Cleanup()
    {
        Interlocked.Exchange(ref _stopped, 1);
        _metricsTimer.Stop();
        if (_session != IntPtr.Zero)
        {
            Native.oyna_session_free(_session);
            _session = IntPtr.Zero;
        }
        lock (_presenterGate)
        {
            if (_presenter != IntPtr.Zero)
            {
                Native.oyna_presenter_destroy(_presenter);
                _presenter = IntPtr.Zero;
            }
        }
        _audio.Dispose();
        FreeHandle();
    }

    private void FreeHandle()
    {
        if (_self.IsAllocated)
        {
            _self.Free();
        }
    }

    private void OnClosed(object sender, WindowEventArgs args)
    {
        Interlocked.Exchange(ref _stopped, 1);
        _metricsTimer.Stop();
        if (_session != IntPtr.Zero)
        {
            _ = Native.oyna_session_disconnect(_session);
        }
        Cleanup();
        Log.Write("session", "window closed");
    }

    private unsafe void PushAudio(AudioPacket packet)
    {
        if (Volatile.Read(ref _stopped) != 0)
        {
            return;
        }
        _audio.Push(
            packet.Data,
            packet.Len,
            (int)packet.SampleRate,
            packet.Channels,
            packet.Encoding);
    }

    private unsafe void Push(AccessUnit unit)
    {
        if (Volatile.Read(ref _stopped) != 0)
        {
            return;
        }
        lock (_presenterGate)
        {
            if (_presenter != IntPtr.Zero)
            {
                _ = Native.oyna_presenter_push(
                    _presenter,
                    unit.Data,
                    unit.Len,
                    unit.PtsUs,
                    unit.Keyframe);
            }
        }
    }

    private void ShowClipboard(string text)
    {
        try
        {
            var package = new DataPackage();
            package.SetText(text);
            Clipboard.SetContent(package);
            Clipboard.Flush();
            MetricsText.Text = "Clipboard received.";
        }
        catch (Exception error)
        {
            Log.Write("clipboard", error.Message);
        }
    }

    private void ShowNotice(string text)
    {
        if (string.IsNullOrEmpty(text))
        {
            return;
        }
        MetricsText.Text = text;
    }

    private static unsafe SessionWindow? WindowFor(void* userData)
    {
        return userData is null
            ? null
            : GCHandle.FromIntPtr((IntPtr)userData).Target as SessionWindow;
    }

    [UnmanagedCallersOnly(CallConvs = [typeof(CallConvCdecl)])]
    private static unsafe void OnState(void* userData, int state, byte* detail)
    {
        var window = WindowFor(userData);
        if (window is null)
        {
            return;
        }
        var text = detail is null ? string.Empty : Marshal.PtrToStringUTF8((IntPtr)detail) ?? string.Empty;
        window.DispatcherQueue.TryEnqueue(() => window.HandleState(state, text));
    }

    [UnmanagedCallersOnly(CallConvs = [typeof(CallConvCdecl)])]
    private static unsafe void OnInfo(void* userData, StreamInfo* info)
    {
        if (info is null)
        {
            return;
        }
        var window = WindowFor(userData);
        if (window is null)
        {
            return;
        }
        var copy = *info;
        window.DispatcherQueue.TryEnqueue(() => window.HandleInfo(copy));
    }

    [UnmanagedCallersOnly(CallConvs = [typeof(CallConvCdecl)])]
    private static unsafe void OnVideo(void* userData, AccessUnit* unit)
    {
        if (unit is null || unit->Data is null || unit->Len == 0)
        {
            return;
        }
        WindowFor(userData)?.Push(*unit);
    }

    [UnmanagedCallersOnly(CallConvs = [typeof(CallConvCdecl)])]
    private static unsafe void OnAudio(void* userData, AudioPacket* packet)
    {
        if (packet is null || packet->Data is null || packet->Len == 0)
        {
            return;
        }
        WindowFor(userData)?.PushAudio(*packet);
    }

    [UnmanagedCallersOnly(CallConvs = [typeof(CallConvCdecl)])]
    private static unsafe void OnClipboard(void* userData, byte* text)
    {
        var window = WindowFor(userData);
        if (window is null)
        {
            return;
        }
        var copy = text is null ? string.Empty : Marshal.PtrToStringUTF8((IntPtr)text) ?? string.Empty;
        window.DispatcherQueue.TryEnqueue(() => window.ShowClipboard(copy));
    }

    [UnmanagedCallersOnly(CallConvs = [typeof(CallConvCdecl)])]
    private static unsafe void OnNotice(void* userData, byte* text)
    {
        var window = WindowFor(userData);
        if (window is null)
        {
            return;
        }
        var copy = text is null ? string.Empty : Marshal.PtrToStringUTF8((IntPtr)text) ?? string.Empty;
        window.DispatcherQueue.TryEnqueue(() => window.ShowNotice(copy));
    }
}
