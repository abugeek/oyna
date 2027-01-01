using System.Diagnostics;
using System.Runtime.CompilerServices;
using System.Runtime.InteropServices;
using Microsoft.UI.Composition;
using Microsoft.UI.Windowing;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Hosting;
using Microsoft.UI.Xaml.Input;
using Microsoft.UI.Xaml.Media;
using Oyna.WinUI.Input;
using Windows.ApplicationModel.DataTransfer;
using Windows.Graphics;
using Windows.Storage;
using Windows.Storage.Pickers;
using Windows.System;
using Windows.UI.ViewManagement;
using WinRT;

namespace Oyna.WinUI;

/// <summary>
/// One remote session: the Rust viewer owns the socket, and the native
/// presenter draws into a popup anchored to this window's client area. The
/// popup is also what receives pointer and keyboard input, so the C# side only
/// has to lay it out.
/// </summary>
public sealed partial class SessionWindow : Window
{
    private const int TopBarHeight = 44;

    private readonly SessionOptions _options;
    private readonly object _presenterGate = new();
    private readonly AudioPlayer _audio = new();
    private readonly DispatcherTimer _metricsTimer;
    private readonly DispatcherTimer _fileTimer;
    private GCHandle _self;
    private IntPtr _session;
    /// The machine's pads, forwarded to this session (Phase 3 plan 05 M4).
    private ControllerInput? _controllers;
    /// The Desk/Game/Auto switch (Phase 3 plan 02 M3). `_modeUpdating` keeps a
    /// programmatic `IsChecked` from looking like a person's click.
    private readonly DispatcherTimer _modeChipTimer;
    private bool _modeUpdating;
    private IntPtr _presenter;
    private StartupFrames? _startupFrames = new();
    private OpeningPresenter? _openingPresenter;
    private long _openedAt, _streamAt, _videoAt;
    private bool _reportedStartup;
    private StreamInfo _info;
    private bool _hasInfo;
    private bool _started;
    private bool _closeWhenClosed;
    private int _stopped;
    /// Set once the window has closed; queued callback work is dropped then.
    private int _windowClosed;
    private ulong _lastPresented;
    private bool _composition;
    /// Full screen, which is what lets a VRR panel follow our frames
    /// (Phase 3 plan 08 M3).
    private bool _fullscreen;
    /// The person's switch. On by default: a game-mode full-screen session is
    /// exactly the case tearing exists for, and the plan lets them turn it off.
    private bool _tearingEnabled = true;
    private ISwapChainPanelNative? _panelNative;
    private readonly Stopwatch _inputClock = Stopwatch.StartNew();
    private readonly DispatcherTimer _moveTimer;
    private readonly DispatcherTimer _decodeWatchTimer;
    private TimeSpan _lastMoveSent;
    private bool _moveScheduled;
    private ushort _pendingMoveX;
    private ushort _pendingMoveY;
    private byte _pendingMoveButtons;
    private byte _pointerButtons;
    /// Raw mouse capture (Phase 3 plan 07 M2). The accumulator lives in
    /// `RawMouseInput`; this window only decides when to lock and how to send.
    private readonly DispatcherTimer _rawMouseTimer;
    private RawMouseInput? _rawMouseInput;
    private SystemKeyHook? _systemKeys;
    private readonly HostKeyTranslator _keys = new();
    private bool _mouseLocked;
    private bool _showTechnicalDetails;
    // The bar hides itself by default once the picture is up; More can keep it.
    private bool _autoHideTopBar = true;
    // "Show technical details" in Settings: unlocks Details and Use TCP in More.
    private readonly bool _developerExtras;
    // The text both sides last agreed on, so a sync never echoes back.
    private string? _lastClipboardText;
    // The display this window asked for; null until the person picks one.
    private uint? _selectedDisplayId;
    private readonly DispatcherTimer _topBarHideTimer;
    private readonly DispatcherTimer _reconnectGraceTimer;
    private readonly DispatcherTimer _reconnectLongWaitTimer;
    private readonly DispatcherTimer _continuityToastTimer;
    private int _veilGeneration;
    private bool _isStreaming;
    private bool _isReconnecting;
    private IReadOnlyList<string>? _pendingInitialFiles;

    // Auto-relative (Phase 3 plan 07 M6): the host's cursor capture and the
    // shared Rust rule decide when to lock, unless the person chose themselves.
    /// The host's game currently has the mouse.
    private bool _cursorCaptured;
    /// Whether the host has ever reported its cursor. A host without the
    /// `cursor` capability never does, and its click-to-lock game-mode
    /// behaviour has to survive.
    private bool _cursorReported;
    /// null means the person has not touched it, so the rule decides.
    /// Otherwise their choice wins until the mode changes or the session ends.
    private bool? _manualRelativeOverride;
    /// The mode as of the last successful read, which the rule needs.
    private int _mode = Native.ModeDesk;
    /// A window in the background must not trap the cursor: auto-lock waits for
    /// the next activation (and still lets a click into the picture lock).
    private bool _windowActive = true;

    internal SessionWindow(SessionOptions options)
    {
        _options = options;
        _keys.HostIsMac = options.HostIsMac;
        try
        {
            InitializeComponent();
        }
        catch (Exception error)
        {
            Log.Write("session", $"XAML init failed: {error}");
            throw;
        }
        KeySink.AddHandler(UIElement.KeyDownEvent, new KeyEventHandler(InputLayer_KeyDown), true);
        KeySink.AddHandler(UIElement.KeyUpEvent, new KeyEventHandler(InputLayer_KeyUp), true);
        Title = options.DisplayName.Length > 0
            ? $"Oyna — {options.DisplayName}"
            : $"Oyna — {options.Host}:{options.Port}";
        WindowIcon.Apply(AppWindow);
        WindowLayout.SetInitialSize(this, 1280, 800);
        AppWindow.Changed += OnAppWindowChanged;
        Activated += OnActivated;
        Closed += OnClosed;

        _metricsTimer = new DispatcherTimer { Interval = TimeSpan.FromSeconds(1) };
        _metricsTimer.Tick += (_, _) => UpdateMetrics();

        // The "Game mode" chip is shown for three seconds on an automatic
        // switch, which is long enough to notice and short enough not to sit
        // over the picture (Phase 3 plan 02 M3).
        _modeChipTimer = new DispatcherTimer { Interval = TimeSpan.FromSeconds(3) };
        _modeChipTimer.Tick += (_, _) =>
        {
            _modeChipTimer.Stop();
            ModeChip.Visibility = Visibility.Collapsed;
        };

        // File drops poll for progress instead of crossing the ABI with a
        // callback: the transfer is short, and the top bar can update four
        // times a second without any delegate lifetime to keep alive.
        _fileTimer = new DispatcherTimer { Interval = TimeSpan.FromMilliseconds(250) };
        _fileTimer.Tick += (_, _) => PollFiles();

        // A decoder that reset cannot show anything until an IDR arrives, and
        // the host's periodic keyframe is up to ten seconds away. Poll the
        // presenter's one-shot flag and ask for a frame immediately; this is
        // what turns a ten-second freeze into a sub-second hiccup.
        _decodeWatchTimer = new DispatcherTimer { Interval = TimeSpan.FromMilliseconds(200) };
        _decodeWatchTimer.Tick += (_, _) => RequestKeyframeIfNeeded();

        // Pointer moves arrive far faster than a 60/120 Hz display. Keep only
        // the newest one and send at most one per 4 ms; buttons and wheel
        // events still go immediately.
        _moveTimer = new DispatcherTimer { Interval = TimeSpan.FromMilliseconds(4) };
        _moveTimer.Tick += (_, _) =>
        {
            _moveTimer.Stop();
            _moveScheduled = false;
            FlushPointerMove();
        };

        // Raw reports arrive at the device's rate — up to 1000 a second — and a
        // datagram each would be a thousand datagrams. One flush per millisecond
        // is 250 Hz at worst, well above any display, and the accumulator means
        // a coarse timer batches the motion instead of losing it.
        _rawMouseTimer = new DispatcherTimer { Interval = TimeSpan.FromMilliseconds(1) };
        _rawMouseTimer.Tick += (_, _) => FlushRawMouse();

        _topBarHideTimer = new DispatcherTimer { Interval = TimeSpan.FromMilliseconds(2500) };
        _topBarHideTimer.Tick += (_, _) =>
        {
            _topBarHideTimer.Stop();
            if (_autoHideTopBar && _isStreaming && TopBar.Visibility == Visibility.Visible)
            {
                SetTopBarVisible(false);
            }
        };

        _reconnectLongWaitTimer = new DispatcherTimer { Interval = TimeSpan.FromSeconds(30) };
        _reconnectLongWaitTimer.Tick += (_, _) =>
        {
            _reconnectLongWaitTimer.Stop();
            if (_isReconnecting)
            {
                HintText.Text = ConsoleExperience.FormatUnreachableMessage(_options.DisplayName);
            }
        };

        // 300ms Wi-Fi hiccup grace buffer: short radio blips recover before
        // flashing a "Reconnecting…" veil over the picture.
        _reconnectGraceTimer = new DispatcherTimer { Interval = TimeSpan.FromMilliseconds(300) };
        _reconnectGraceTimer.Tick += (_, _) =>
        {
            _reconnectGraceTimer.Stop();
            if (_isReconnecting)
            {
                ShowVeil(ConsoleExperience.GetQualityWord(StreamQualityLevel.Reconnecting), showSpinner: true);
                _reconnectLongWaitTimer.Stop();
                _reconnectLongWaitTimer.Start();
            }
        };

        _continuityToastTimer = new DispatcherTimer { Interval = TimeSpan.FromMilliseconds(2500) };
        _continuityToastTimer.Tick += (_, _) =>
        {
            _continuityToastTimer.Stop();
            HideContinuityToast();
        };

        _pendingInitialFiles = options.InitialFilesToSend;
        _showTechnicalDetails = options.ShowDetails;
        _developerExtras = _showTechnicalDetails;
        DetailsToggleButton.IsChecked = _showTechnicalDetails;
        SendFilesButton.Content = Strings.Get("session.send_files");
        DetailsToggleButton.Content = Strings.Get("session.details_toggle");
        AutoHideButton.Content = Strings.Get("session.auto_hide");
        PauseButton.Content = Strings.Get("session.pause_picture");
        DisconnectButton.Content = Strings.Get("session.disconnect");
        AutomationProperties.SetName(DisconnectButton, Strings.Get("session.disconnect"));
        UpdateScreenAction();
        VeilName.Text = _options.DisplayName;
        VeilDeviceIcon.Glyph = ConsoleExperience.ClassifyDeviceGlyph(_options.DisplayName, "host");
        UpdateQualityIndicator(StreamQualityLevel.Connecting);
        MetricsText.Text = ConsoleExperience.FormatSessionStatusLine(
            _options.DisplayName,
            StreamQualityLevel.Connecting,
            null,
            _showTechnicalDetails);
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
            var request = _options.ToRequest(host, code);
            var callbacks = new SessionCallbacks
            {
                OnState = (delegate* unmanaged[Cdecl]<void*, int, byte*, void>)&OnState,
                OnInfo = (delegate* unmanaged[Cdecl]<void*, StreamInfo*, void>)&OnInfo,
                OnVideo = (delegate* unmanaged[Cdecl]<void*, AccessUnit*, void>)&OnVideo,
                OnAudio = (delegate* unmanaged[Cdecl]<void*, AudioPacket*, void>)&OnAudio,
                OnClipboard = (delegate* unmanaged[Cdecl]<void*, byte*, void>)&OnClipboard,
                OnClipboardPicture = (delegate* unmanaged[Cdecl]<void*, void>)&OnClipboardPicture,
                OnNotice = (delegate* unmanaged[Cdecl]<void*, byte*, void>)&OnNotice,
                OnRumble = (delegate* unmanaged[Cdecl]<void*, byte, ushort, ushort, void>)&OnRumble,
                OnMode = (delegate* unmanaged[Cdecl]<void*, int, int, void>)&OnMode,
                OnCursorCaptured = (delegate* unmanaged[Cdecl]<void*, int, void>)&OnCursorCaptured,
                UserData = (void*)GCHandle.ToIntPtr(_self),
            };
            int error;
            if (_options.ListenKey is { Length: 32 } listenKey)
            {
                fixed (byte* key = listenKey)
                {
                    _session = Native.oyna_session_listen(&request, App.Identity, &callbacks, out error, key);
                }
            }
            else
            {
                _openedAt = Stopwatch.GetTimestamp();
                _session = Native.oyna_session_connect(&request, App.Identity, &callbacks, out error);
            }
            if (_session == IntPtr.Zero)
            {
                var message = Native.LastError();
                var friendly = FriendlyConnectError(message);
                UpdateQualityIndicator(StreamQualityLevel.Disconnected);
                MetricsText.Text = friendly;
                ShowVeil(friendly, showSpinner: false);
                // The technical text stays in the log, where a report picks it up.
                Log.Write("session", $"connect to {_options.Host}:{_options.Port} failed ({error}): {message}");
                FreeHandle();
                return;
            }
            _ = _audio.StartAsync();
            if (_options.ListenKey != null)
            {
                var stop = new Button { Content = Strings.Get("session.stop_listening"), HorizontalAlignment = HorizontalAlignment.Center };
                stop.Click += (_, _) => Close();
                Content = new StackPanel
                {
                    VerticalAlignment = VerticalAlignment.Center, Spacing = 16,
                    Children = { new TextBlock { Text = _options.DisplayName, HorizontalAlignment = HorizontalAlignment.Center },
                        new TextBlock { Text = Strings.Get("session.listening"), HorizontalAlignment = HorizontalAlignment.Center }, stop }
                };
                AppWindow.Resize(new SizeInt32(480, 300));
                return;
            }
            _controllers = new ControllerInput(() => _session, message => Log.Write("controller", message));
            _controllers.Start();
            _rawMouseInput = new RawMouseInput(
                WinRT.Interop.WindowNative.GetWindowHandle(this),
                ScheduleRawFlush,
                OnMouseLockLost);
            // Win+V, Alt+Tab and the Windows key go to the computer on screen
            // while this window is in front, not to this PC.
            _systemKeys = new SystemKeyHook(
                () => _windowActive && _session != IntPtr.Zero && Volatile.Read(ref _windowClosed) == 0,
                SendKeysym);
            Log.Write(
                "session",
                $"connecting to {_options.Host}:{_options.Port} auth={_options.Auth} " +
                $"{_options.Width}x{_options.Height}@{_options.Fps}");
            _metricsTimer.Start();
            _decodeWatchTimer.Start();
            UpdateQualityIndicator(StreamQualityLevel.Connecting);
            MetricsText.Text = ConsoleExperience.FormatSessionStatusLine(
                _options.DisplayName,
                StreamQualityLevel.Connecting,
                null,
                _showTechnicalDetails);
        }
        finally
        {
            Marshal.FreeHGlobal(host);
            Marshal.FreeHGlobal(code);
        }
    }

    private bool _isPaused;

    private void FallbackTcp_Click(object sender, RoutedEventArgs e)
    {
        TriggerTcpFallback();
    }

    private void FallbackTcpAccelerator_Invoked(KeyboardAccelerator sender, KeyboardAcceleratorInvokedEventArgs args)
    {
        args.Handled = true;
        TriggerTcpFallback();
    }

    private void TriggerTcpFallback()
    {
        if (_session == IntPtr.Zero)
        {
            return;
        }
        var res = Native.oyna_session_trigger_tcp_fallback(_session);
        if (res == Native.Ok)
        {
            Log.Write("session", "switched video delivery to TCP fallback");
            MetricsText.Text = Strings.Get("sessionwin.slower");
        }
    }

    private void Pause_Click(object sender, RoutedEventArgs e)
    {
        if (_session == IntPtr.Zero)
        {
            return;
        }
        _isPaused = !_isPaused;
        Native.oyna_session_set_paused(_session, _isPaused ? 1 : 0);
        PauseButton.Content = Strings.Get(_isPaused ? "session.resume_picture" : "session.pause_picture");
        if (_isPaused)
        {
            UpdateQualityIndicator(StreamQualityLevel.Paused);
            MetricsText.Text = ConsoleExperience.FormatSessionStatusLine(
                _options.DisplayName,
                StreamQualityLevel.Paused,
                null,
                _showTechnicalDetails);
        }
        else
        {
            UpdateMetrics();
        }
        Log.Write("session", _isPaused ? "session paused" : "session resumed");
    }

    private async void SendFiles_Click(object sender, RoutedEventArgs e) => await PickAndSendFilesAsync();

    private void SendFilesAccelerator_Invoked(KeyboardAccelerator sender, KeyboardAcceleratorInvokedEventArgs args)
    {
        args.Handled = true;
        _ = PickAndSendFilesAsync();
    }

    private async Task PickAndSendFilesAsync()
    {
        if (_session == IntPtr.Zero)
        {
            return;
        }
        var picker = new FileOpenPicker();
        picker.FileTypeFilter.Add("*");
        WinRT.Interop.InitializeWithWindow.Initialize(picker, WinRT.Interop.WindowNative.GetWindowHandle(this));
        var files = await picker.PickMultipleFilesAsync();
        if (files is null || files.Count == 0)
        {
            return;
        }
        var paths = files.Where(f => !string.IsNullOrEmpty(f.Path)).Select(f => f.Path).ToList();
        if (paths.Count > 0)
        {
            SendDroppedFiles(paths);
        }
    }

    private void DetailsToggle_Click(object sender, RoutedEventArgs e)
    {
        _showTechnicalDetails = DetailsToggleButton.IsChecked == true;
        UpdateMetrics();
    }

    private void AutoHide_Click(object sender, RoutedEventArgs e)
    {
        _autoHideTopBar = AutoHideButton.IsChecked == true;
        if (_autoHideTopBar)
        {
            ScheduleTopBarHide();
        }
        else
        {
            _topBarHideTimer.Stop();
            SetTopBarVisible(true);
        }
    }

    private void TopBar_SizeChanged(object sender, SizeChangedEventArgs e)
    {
        // More is always there; on a narrow window it also takes the capsule's
        // own buttons so nothing has to scroll.
        var narrow = e.NewSize.Width < 680;
        TopBarActionsScroll.Visibility = narrow ? Visibility.Collapsed : Visibility.Visible;
        FileStatusText.MaxWidth = Math.Clamp(e.NewSize.Width - 440, 0, 320);
        if (_isStreaming && e.NewSize.Height != e.PreviousSize.Height)
        {
            UpdatePresenterRect();
        }
    }

    private void TopBarOverflow_Click(object sender, RoutedEventArgs e)
    {
        var menu = new MenuFlyout();
        var narrow = TopBarActionsScroll.Visibility != Visibility.Visible;
        if (narrow)
        {
            var fsItem = new MenuFlyoutItem { Text = FullScreenButton.Content?.ToString() ?? Strings.Get("sessionwin.full_screen") };
            fsItem.Click += (_, _) => FullScreen_Click(FullScreenButton, new RoutedEventArgs());
            menu.Items.Add(fsItem);
            var sendItem = new MenuFlyoutItem { Text = SendFilesButton.Content?.ToString() ?? Strings.Get("session.send_files") };
            sendItem.Click += (_, _) => SendFiles_Click(SendFilesButton, new RoutedEventArgs());
            menu.Items.Add(sendItem);
            menu.Items.Add(new MenuFlyoutSeparator());
        }
        var displays = ReadDisplays();
        if (displays.Count > 1)
        {
            var displayMenu = new MenuFlyoutSubItem { Text = Strings.Get("session.display") };
            foreach (var (id, name) in displays)
            {
                var item = new RadioMenuFlyoutItem
                {
                    Text = name,
                    GroupName = "SessionDisplay",
                    IsChecked = _selectedDisplayId == id,
                };
                item.Click += (_, _) => SelectDisplay(id);
                displayMenu.Items.Add(item);
            }
            menu.Items.Add(displayMenu);
        }
        var soundItem = new MenuFlyoutItem { Text = Strings.Get("session.sound") };
        // After this menu has closed, or closing it would close the slider too.
        soundItem.Click += (_, _) => DispatcherQueue.TryEnqueue(() => SoundFlyout.ShowAt(TopBarOverflowButton));
        menu.Items.Add(soundItem);
        if (ModeSwitch.Visibility == Visibility.Visible)
        {
            var modeMenu = new MenuFlyoutSubItem { Text = Strings.Get("session.game_mode") };
            AddModeItem(modeMenu, "Desk", DeskModeButton);
            AddModeItem(modeMenu, "Game", GameModeButton);
            AddModeItem(modeMenu, "Auto", AutoModeButton);
            menu.Items.Add(modeMenu);
        }
        var lockItem = new MenuFlyoutItem { Text = MouseLockButton.Content?.ToString() ?? Strings.Get("sessionwin.mouse_lock") };
        lockItem.Click += (_, _) => MouseLock_Click(MouseLockButton, new RoutedEventArgs());
        menu.Items.Add(lockItem);
        var autoHideItem = new ToggleMenuFlyoutItem { Text = Strings.Get("sessionwin.auto_hide_menu"), IsChecked = _autoHideTopBar };
        autoHideItem.Click += (_, _) =>
        {
            AutoHideButton.IsChecked = autoHideItem.IsChecked;
            AutoHide_Click(AutoHideButton, new RoutedEventArgs());
        };
        menu.Items.Add(autoHideItem);
        var pauseItem = new MenuFlyoutItem { Text = PauseButton.Content?.ToString() ?? "Pause picture" };
        pauseItem.Click += (_, _) => Pause_Click(PauseButton, new RoutedEventArgs());
        menu.Items.Add(pauseItem);
        var picture = new MenuFlyoutItem { Text = Strings.Get("session.picture_text"), IsEnabled = !_isPaused && !_readingPicture };
        picture.Click += async (_, _) => await ReadPictureAsync();
        menu.Items.Add(picture);
        var still = new MenuFlyoutItem { Text = Strings.Get("quick.still"), IsEnabled = picture.IsEnabled };
        still.Click += async (_, _) => await MarkStillAsync();
        menu.Items.Add(still);
        var draw = new MenuFlyoutItem { Text = Strings.Get(_drawing ? "quick.done" : "quick.draw") };
        draw.Click += (_, _) => ToggleDrawing();
        menu.Items.Add(draw);
        if (_developerExtras)
        {
            menu.Items.Add(new MenuFlyoutSeparator());
            var detailsItem = new ToggleMenuFlyoutItem { Text = Strings.Get("session.details_toggle"), IsChecked = DetailsToggleButton.IsChecked == true };
            detailsItem.Click += (_, _) =>
            {
                DetailsToggleButton.IsChecked = detailsItem.IsChecked;
                DetailsToggle_Click(DetailsToggleButton, new RoutedEventArgs());
            };
            menu.Items.Add(detailsItem);
            var tcpItem = new MenuFlyoutItem { Text = FallbackTcpButton.Content?.ToString() ?? Strings.Get("sessionwin.fallback_tcp") };
            tcpItem.Click += (_, _) => FallbackTcp_Click(FallbackTcpButton, new RoutedEventArgs());
            menu.Items.Add(tcpItem);
        }
        menu.ShowAt((FrameworkElement)sender);
    }

    /// The host's displays as (id, label); a label falls back to "Display N".
    private unsafe List<(uint Id, string Name)> ReadDisplays()
    {
        var result = new List<(uint, string)>();
        if (_session == IntPtr.Zero)
        {
            return result;
        }
        var count = Native.oyna_session_display_count(_session);
        var name = stackalloc byte[128];
        for (uint index = 0; index < count && index < 32; index++)
        {
            if (Native.oyna_session_display_at(_session, index, out var id, out var width, out var height, name, 128) != Native.Ok)
            {
                continue;
            }
            var label = Marshal.PtrToStringUTF8((IntPtr)name);
            if (string.IsNullOrWhiteSpace(label))
            {
                label = Strings.Format("sessionwin.display_n", index + 1);
            }
            if (width > 0 && height > 0)
            {
                label = $"{label} ({width}×{height})";
            }
            result.Add((id, label));
        }
        return result;
    }

    private void SelectDisplay(uint id)
    {
        if (_session == IntPtr.Zero)
        {
            return;
        }
        if (Native.oyna_session_select_display(_session, id) == Native.Ok)
        {
            _selectedDisplayId = id;
        }
    }

    private static void AddModeItem(MenuFlyoutSubItem menu, string text, RadioButton source)
    {
        var item = new RadioMenuFlyoutItem
        {
            Text = text,
            GroupName = "SessionMode",
            IsChecked = source.IsChecked == true,
        };
        item.Click += (_, _) => source.IsChecked = true;
        menu.Items.Add(item);
    }

    private void ToggleTopBarAccelerator_Invoked(KeyboardAccelerator sender, KeyboardAcceleratorInvokedEventArgs args)
    {
        args.Handled = true;
        if (TopBar.Visibility == Visibility.Visible)
        {
            _topBarHideTimer.Stop();
            SetTopBarVisible(false);
        }
        else
        {
            SetTopBarVisible(true);
            if (_autoHideTopBar)
            {
                ScheduleTopBarHide();
            }
        }
    }

    private void SessionRoot_PointerMoved(object sender, PointerRoutedEventArgs e)
    {
        if (!_autoHideTopBar)
        {
            return;
        }
        var y = e.GetCurrentPoint(SessionRoot).Position.Y;
        if (y <= TopBarHeight)
        {
            if (TopBar.Visibility != Visibility.Visible)
            {
                SetTopBarVisible(true);
            }
            _topBarHideTimer.Stop();
        }
        else if (TopBar.Visibility == Visibility.Visible && !_topBarHideTimer.IsEnabled)
        {
            ScheduleTopBarHide();
        }
    }

    private void ScheduleTopBarHide()
    {
        if (!_autoHideTopBar || !_isStreaming)
        {
            return;
        }
        _topBarHideTimer.Stop();
        _topBarHideTimer.Start();
    }

    private void SetTopBarVisible(bool visible)
    {
        TopBar.Visibility = visible ? Visibility.Visible : Visibility.Collapsed;
        UpdatePresenterRect();
    }

    // XAML measures in DIPs. The native popup uses client pixels.
    private int CurrentTopBarHeight()
    {
        if (TopBar.Visibility != Visibility.Visible) return 0;
        var height = TopBar.ActualHeight > 0 ? TopBar.ActualHeight : TopBarHeight;
        return (int)Math.Ceiling(height * (TopBar.XamlRoot?.RasterizationScale ?? 1.0));
    }

    private void UpdateScreenAction()
    {
        var label = Strings.Get(_fullscreen ? "session.windowed" : "session.full_screen");
        FullScreenButton.Content = label;
        AutomationProperties.SetName(FullScreenButton, label);
        ToolTipService.SetToolTip(FullScreenButton, $"{label} (F11)");
    }

    private void ShowVeil(string text, bool showSpinner = true)
    {
        var generation = ++_veilGeneration;
        HintText.Text = text;
        HintText.Visibility = Visibility.Visible;
        VeilSpinner.IsActive = showSpinner;
        VeilSpinner.Visibility = showSpinner ? Visibility.Visible : Visibility.Collapsed;
        var wasCollapsed = SessionVeilCard.Visibility != Visibility.Visible;
        SessionVeilCard.Visibility = Visibility.Visible;
        if (wasCollapsed && new UISettings().AnimationsEnabled)
        {
            var visual = ElementCompositionPreview.GetElementVisual(SessionVeilCard);
            var fade = visual.Compositor.CreateScalarKeyFrameAnimation();
            fade.InsertKeyFrame(0f, 0f);
            fade.InsertKeyFrame(1f, 1f);
            fade.Duration = TimeSpan.FromMilliseconds(220);
            visual.StartAnimation("Opacity", fade);
        }
        else if (_veilGeneration == generation)
        {
            ElementCompositionPreview.GetElementVisual(SessionVeilCard).Opacity = 1f;
        }
    }

    private void RevealPicture()
    {
        if (OpeningCover.Visibility != Visibility.Visible) return;
        if (!new UISettings().AnimationsEnabled || OpeningCover.ActualWidth <= 0)
        {
            OpeningCover.Visibility = Visibility.Collapsed;
            return;
        }

        var compositor = ElementCompositionPreview.GetElementVisual(OpeningCover).Compositor;
        var batch = compositor.CreateScopedBatch(CompositionBatchTypes.Animation);
        foreach (var panel in new[] { LeftShutter, RightShutter })
        {
            var visual = ElementCompositionPreview.GetElementVisual(panel);
            var motion = compositor.CreateScalarKeyFrameAnimation();
            motion.InsertKeyFrame(0f, 1f);
            motion.InsertKeyFrame(1f, 0f);
            motion.Duration = TimeSpan.FromMilliseconds(280);
            visual.CenterPoint = new System.Numerics.Vector3(panel == LeftShutter ? 0f : (float)panel.ActualWidth, 0f, 0f);
            visual.StartAnimation("Scale.X", motion);
        }
        batch.Completed += (_, _) => DispatcherQueue.TryEnqueue(() => OpeningCover.Visibility = Visibility.Collapsed);
        batch.End();
    }

    private void HideVeil()
    {
        var generation = ++_veilGeneration;
        if (SessionVeilCard.Visibility != Visibility.Visible)
        {
            HintText.Visibility = Visibility.Collapsed;
            VeilSpinner.IsActive = false;
            return;
        }
        if (!new UISettings().AnimationsEnabled)
        {
            HintText.Visibility = Visibility.Collapsed;
            VeilSpinner.IsActive = false;
            SessionVeilCard.Visibility = Visibility.Collapsed;
            return;
        }
        var visual = ElementCompositionPreview.GetElementVisual(SessionVeilCard);
        var compositor = visual.Compositor;
        var batch = compositor.CreateScopedBatch(CompositionBatchTypes.Animation);
        var fade = compositor.CreateScalarKeyFrameAnimation();
        fade.InsertKeyFrame(0f, visual.Opacity);
        fade.InsertKeyFrame(1f, 0f);
        fade.Duration = TimeSpan.FromMilliseconds(180);
        visual.StartAnimation("Opacity", fade);
        batch.End();
        batch.Completed += (_, _) =>
        {
            DispatcherQueue.TryEnqueue(() =>
            {
                if (_veilGeneration == generation)
                {
                    HintText.Visibility = Visibility.Collapsed;
                    VeilSpinner.IsActive = false;
                    SessionVeilCard.Visibility = Visibility.Collapsed;
                    visual.Opacity = 1f;
                }
            });
        };
    }

    private void ShowContinuityToast(string message)
    {
        if (string.IsNullOrWhiteSpace(message))
        {
            return;
        }
        ContinuityToastText.Text = message;
        ContinuityToast.Visibility = Visibility.Visible;
        if (new UISettings().AnimationsEnabled)
        {
            var visual = ElementCompositionPreview.GetElementVisual(ContinuityToast);
            var fade = visual.Compositor.CreateScalarKeyFrameAnimation();
            fade.InsertKeyFrame(0f, 0f);
            fade.InsertKeyFrame(1f, 1f);
            fade.Duration = TimeSpan.FromMilliseconds(180);
            visual.StartAnimation("Opacity", fade);
        }
        _continuityToastTimer.Stop();
        _continuityToastTimer.Start();
    }

    private void HideContinuityToast()
    {
        ContinuityToast.Visibility = Visibility.Collapsed;
    }

    private void UpdateQualityIndicator(StreamQualityLevel level)
    {
        var color = level switch
        {
            StreamQualityLevel.Sharp => Windows.UI.Color.FromArgb(0xFF, 0x22, 0xC5, 0x5E),
            StreamQualityLevel.Adjusting or StreamQualityLevel.Connecting or StreamQualityLevel.Reconnecting =>
                Windows.UI.Color.FromArgb(0xFF, 0xF5, 0x9E, 0x0B),
            _ => Windows.UI.Color.FromArgb(0xFF, 0x8A, 0x94, 0x9E),
        };
        QualityDot.Fill = new SolidColorBrush(color);
    }

    private void Disconnect_Click(object sender, RoutedEventArgs e)
    {
        if (_session == IntPtr.Zero)
        {
            Close();
            return;
        }
        _closeWhenClosed = true;
        _topBarHideTimer.Stop();
        DisconnectButton.IsEnabled = false;
        MetricsText.Text = Strings.Get("session.disconnecting");
        ShowVeil(MetricsText.Text);
        _ = Native.oyna_session_disconnect(_session);
    }

    private void OnAppWindowChanged(AppWindow sender, AppWindowChangedEventArgs args)
    {
        if (args.DidSizeChange || args.DidPositionChange)
        {
            UpdatePresenterRect();
        }
    }

    private void OnActivated(object sender, WindowActivatedEventArgs args)
    {
        _windowActive = args.WindowActivationState != WindowActivationState.Deactivated;
        if (!_windowActive)
        {
            // An app switcher opened on a Mac by Alt+Tab is let go with the window.
            foreach (var (keysym, down) in _keys.Reset())
            {
                SendRawKeysym(keysym, down);
            }
            // Leaving the session is when a person pastes what they copied over
            // there; ask for it now so it is waiting here.
            if (!_readingPicture && _options.IsMine && _isStreaming && _session != IntPtr.Zero)
            {
                Native.oyna_session_request_clipboard(_session);
            }
            return;
        }
        if (!_readingPicture && _options.IsMine)
        {
            _ = PushLocalClipboardAsync();
        }
        // The capture is dropped when the foreground is lost (a cursor trapped
        // in a window the person left is the worst failure here). Coming back
        // with the host still holding the mouse is the normal case after an
        // Alt+Tab, so ask the rule again.
        ApplyAutoRelative();
    }

    // QPC and Stopwatch share a clock. Timer cadence affects when this line
    // is written but never enters any of the recorded durations.
    private void ReportStartup(PresenterStats stats)
    {
        if (_reportedStartup || stats.FirstPresentQpc == 0 || stats.FirstDecodedQpc == 0) return;
        _reportedStartup = true;
        long Us(long ticks) => Stopwatch.GetElapsedTime(_options.StartedAt, ticks).Ticks / 10;
        var origin = _options.FromCard ? "card" : "connect";
        Log.Write("session", $"oyna_startup platform=windows origin={origin} endpoint=dxgi " +
            $"open_us={Us(_openedAt)} stream_us={Us(Interlocked.Read(ref _streamAt))} " +
            $"video_us={Us(Interlocked.Read(ref _videoAt))} decoded_us={Us(stats.FirstDecodedQpc)} " +
            $"first_us={Us(stats.FirstPresentQpc)}");
    }

    // A session may close or switch surfaces before the first 200 ms tick.
    // Keep the native timestamps from the original presentation in that case.
    private void ReportStartupBeforeDestroy()
    {
        if (!_reportedStartup && Native.oyna_presenter_stats(_presenter, out var stats) == Native.Ok)
            ReportStartup(stats);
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

        ReportStartup(stats);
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
        // The text shows RTT alone, but a latency spike can come from the
        // encoder, the network or the playout queue. Log the whole breakdown so
        // a stress run can be read back instead of guessed at.
        Log.Write(
            "metrics",
            $"rtt={metrics.RttMs:0.0}/{metrics.RttP95Ms:0.0} " +
            $"encode={metrics.EncodeMs:0.0}/{metrics.EncodeP95Ms:0.0} " +
            $"transit={metrics.TransitMs:0.0}/{metrics.TransitP95Ms:0.0} " +
            $"age={metrics.CaptureAgeMs:0.0}/{metrics.CaptureAgeP95Ms:0.0} " +
            $"loss={metrics.PacketLossPct:0.0}/{metrics.PacketLossP95Pct:0.0} " +
            $"pongs={metrics.Pongs} presented={presentedFps:0} decoded={stats.Decoded} failures={stats.Failures}");

        var display = _hasInfo ? $"{_info.Width}×{_info.Height} · {_info.Fps} fps · " : string.Empty;
        var technicalSummary =
            $"{display}{codec} · {transport} · {metrics.RttMs:0} ms" +
            $" · {metrics.PacketLossPct:0.0}% loss · {presentedFps:0} fps presented" +
            (_audio.IsRunning ? " · audio 48 kHz" : string.Empty) +
            (stats.Failures > 0 ? $" · {stats.Failures} decode errors" : string.Empty);

        var qualityLevel = ConsoleExperience.EvaluateStreamQuality(
            _isStreaming || _hasInfo,
            _isPaused,
            _isReconnecting,
            metrics.RttMs,
            metrics.PacketLossPct,
            stats.Failures);
        UpdateQualityIndicator(qualityLevel);
        MetricsText.Text = ConsoleExperience.FormatSessionStatusLine(
            _options.DisplayName,
            qualityLevel,
            technicalSummary,
            _showTechnicalDetails);

        if (_hudVisible)
        {
            HudText.Text =
                $"{display}{codec} · {transport}\n" +
                $"Presented  {presentedFps:0} fps\n" +
                $"Round trip {metrics.RttMs:0.0} ms (p95 {metrics.RttP95Ms:0.0})\n" +
                $"Decode     {stats.Decoded} frames, {stats.Failures} errors\n" +
                $"Capture age {metrics.CaptureAgeMs:0.0} ms\n" +
                $"Packet loss {metrics.PacketLossPct:0.0}%";
        }
    }

    private bool _hudVisible;

    private void HudAccelerator_Invoked(
        Microsoft.UI.Xaml.Input.KeyboardAccelerator sender,
        Microsoft.UI.Xaml.Input.KeyboardAcceleratorInvokedEventArgs args)
    {
        _hudVisible = !_hudVisible;
        HudPanel.Visibility = _hudVisible ? Visibility.Visible : Visibility.Collapsed;
        if (_hudVisible)
        {
            UpdateMetrics();
        }
        args.Handled = true;
    }

    private void Mute_Click(object sender, RoutedEventArgs e) => ApplyVolume();

    private void Volume_ValueChanged(object sender, Microsoft.UI.Xaml.Controls.Primitives.RangeBaseValueChangedEventArgs e) => ApplyVolume();

    private void ApplyVolume()
    {
        _audio.SetVolume(VolumeSlider.Value / 100.0, MuteButton.IsChecked == true);
        MuteButton.Content = MuteButton.IsChecked == true ? Strings.Get("sessionwin.unmute") : Strings.Get("sessionwin.mute");
    }

    /// Consumes the presenter's one-shot "decoder reset" flag. The presenter
    /// reads it and the shell asks the host for an IDR, so the next frame the
    /// decoder can use arrives in one round trip instead of at the host's next
    /// periodic keyframe.
    private void RequestKeyframeIfNeeded()
    {
        if (_session == IntPtr.Zero)
        {
            return;
        }
        PresenterStats stats = default;
        lock (_presenterGate)
        {
            if (_presenter == IntPtr.Zero ||
                Native.oyna_presenter_stats(_presenter, out stats) != Native.Ok)
            {
                return;
            }
        }
        ReportStartup(stats);
        if (stats.NeedsKeyframe == 0)
        {
            return;
        }
        if (Native.oyna_session_request_keyframe(_session) == Native.Ok)
        {
            Log.Write("presenter", "decoder reset; requested a keyframe");
        }
    }

    private void HandleState(int state, string detail)
    {
        if (_options.ListenKey != null)
        {
            if (state is Native.StateFailed or Native.StateClosed)
            {
                _audio.Dispose();
                if (Content is StackPanel panel && panel.Children[1] is TextBlock status)
                    status.Text = Strings.Get("session.listen_error");
            }
            return;
        }
        switch (state)
        {
            case Native.StateStreaming:
                Log.Write("session", $"streaming: {detail}");
                _reconnectGraceTimer.Stop();
                _reconnectLongWaitTimer.Stop();
                _isStreaming = true;
                // A new link starts with video running. Preserve the user's
                // pause choice so the picture and Resume button stay in sync.
                if (_isReconnecting && _isPaused && _session != IntPtr.Zero)
                {
                    Native.oyna_session_set_paused(_session, 1);
                }
                _isReconnecting = false;
                RevealPicture();
                HideVeil();
                // Ask for Opus; the C# player decodes it to the same 48 kHz
                // stereo 16-bit frames and still accepts PCM from an older host.
                _ = Native.oyna_session_set_audio(_session, 1, 1);
                // The host's capabilities arrive before the first frame, so by
                // now the switch knows whether to show itself (02 M3).
                UpdateModeUi();
                // The cursor callback only fires on a change, so a game that
                // already took the mouse before this shell listened would be
                // missed; read the state once.
                RefreshCursorState();
                UpdateMetrics();
                if (_pendingInitialFiles is { Count: > 0 } filesToSend)
                {
                    _pendingInitialFiles = null;
                    SendDroppedFiles(filesToSend.ToList());
                }
                if (_autoHideTopBar)
                {
                    ScheduleTopBarHide();
                }
                break;
            case Native.StateResuming:
                // Plan 18 A: keep the last frame, wait 300ms before flashing a
                // reconnecting veil so brief Wi-Fi blips vanish invisibly.
                Log.Write("session", $"reconnecting: {detail}");
                _isReconnecting = true;
                UpdateQualityIndicator(StreamQualityLevel.Reconnecting);
                MetricsText.Text = ConsoleExperience.FormatSessionStatusLine(
                    _options.DisplayName,
                    StreamQualityLevel.Reconnecting,
                    null,
                    _showTechnicalDetails);
                _reconnectGraceTimer.Stop();
                _reconnectGraceTimer.Start();
                break;
            case Native.StateFailed:
                Log.Write("session", $"failed: {detail}");
                _reconnectGraceTimer.Stop();
                _reconnectLongWaitTimer.Stop();
                _isStreaming = false;
                DisconnectButton.IsEnabled = true;
                _isReconnecting = false;
                UpdateQualityIndicator(StreamQualityLevel.Disconnected);
                var friendlyFailure = FriendlyConnectError(detail);
                MetricsText.Text = friendlyFailure;
                ShowVeil(friendlyFailure, showSpinner: false);
                SetTopBarVisible(true);
                Cleanup();
                break;
            case Native.StateClosed:
                Log.Write("session", "closed");
                _reconnectGraceTimer.Stop();
                _reconnectLongWaitTimer.Stop();
                _isStreaming = false;
                DisconnectButton.IsEnabled = true;
                _isReconnecting = false;
                UpdateQualityIndicator(StreamQualityLevel.Disconnected);
                MetricsText.Text = ConsoleExperience.GetQualityWord(StreamQualityLevel.Disconnected);
                ShowVeil(ConsoleExperience.GetQualityWord(StreamQualityLevel.Disconnected), showSpinner: false);
                SetTopBarVisible(true);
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

    // A composition swap chain needs no HWND. Start D3D11 and the decoder
    // as soon as the negotiated format arrives, while WinUI is activating
    // the window. Never create a surface of arbitrary size from a peer ACK.
    // Capture exclusion still uses the UI path with the real window handle.
    private static IntPtr PrepareComposition(StreamInfo info)
    {
        if (info.Width is < 2 or > 4096 || info.Height is < 2 or > 4096 ||
            (long)info.Width * info.Height > 3840 * 2160 ||
            !string.IsNullOrEmpty(Environment.GetEnvironmentVariable("OYNA_PRESENTER_PRIVATE")))
            return IntPtr.Zero;

        return Native.oyna_presenter_create_composition(
            IntPtr.Zero, info.Width, info.Height, info.Codec, info.Width, info.Height, info.Fps);
    }

    private async Task AttachWhenReadyAsync(StreamInfo info, StartupFrames incoming, Task<IntPtr> creation)
    {
        try
        {
            await creation.ConfigureAwait(false);
        }
        catch (Exception error)
        {
            Log.Write("presenter", $"early setup failed: {error.Message}");
        }
        Post(() => HandleInfo(info, incoming));
    }

    private void HandleInfo(StreamInfo info, StartupFrames incoming)
    {
        // Several display changes can arrive before the UI thread runs.
        lock (_presenterGate)
        {
            if (_startupFrames != incoming) return;
        }
        _info = info;
        _hasInfo = true;
        Log.Write(
            "session",
            $"stream {info.Width}x{info.Height}@{info.Fps} codec={info.Codec} " +
            $"transport={info.Transport} encrypted={info.Encrypted} input_space={info.InputSpace}");
        ResizeToStream(info);
        EnsurePresenter(incoming);
        lock (_presenterGate)
        {
            // Fullscreen, a failed open or a different surface may have won.
            DiscardOpeningPresenter();
        }
        UpdateModeUi();
    }

    private void DiscardOpeningPresenter()
    {
        _openingPresenter?.Discard();
        _openingPresenter = null;
    }

    private void ResizeToStream(StreamInfo info)
    {
        try
        {
            var area = DisplayArea.GetFromWindowId(AppWindow.Id, DisplayAreaFallback.Primary).WorkArea;
            var maxWidth = Math.Max(480, area.Width - 80);
            var maxHeight = Math.Max(280, area.Height - 120 - TopBarHeight);
            // One scale for both axes: the presenter fills the surface with the
            // stream, so a window whose client is wider or taller than the
            // stream aspect would stretch the picture (a 2560x1440 stream in a
            // 2480x1284 client is 3% wider and 11% shorter than life).
            var scale = Math.Min(
                1.0,
                Math.Min((double)maxWidth / info.Width, (double)maxHeight / info.Height));
            var width = Math.Max(320, (int)Math.Round(info.Width * scale));
            var height = Math.Max(200, (int)Math.Round(info.Height * scale));
            AppWindow.ResizeClient(new SizeInt32(width, height + TopBarHeight));
        }
        catch (Exception error)
        {
            Log.Write("session", $"could not size the window to the stream: {error.Message}");
        }
    }

    private void EnsurePresenter(StartupFrames? incoming = null)
    {
        if (!_hasInfo)
        {
            return;
        }
        if (Native.oyna_presenter_supported() == 0)
        {
            MetricsText.Text = Strings.Get("sessionwin.no_presenter");
            return;
        }

        lock (_presenterGate)
        {
            if (_startupFrames != incoming) return;
            if (_presenter != IntPtr.Zero)
            {
                _ = Native.oyna_presenter_configure(
                    _presenter,
                    _info.Codec,
                    _info.Width,
                    _info.Height,
                    _info.Fps);
                if (_composition)
                {
                    UpdateCompositionSize();
                }
                else if (Win32.GetClientRect(
                    WinRT.Interop.WindowNative.GetWindowHandle(this), out var rect))
                {
                    var top = CurrentTopBarHeight();
                    _ = Native.oyna_presenter_set_frame(
                        _presenter, 0, top,
                        Math.Max(2, rect.Width), Math.Max(2, rect.Height - top));
                }
                FlushStartupFrames();
                return;
            }

            // A SwapChainPanel is composed by DWM, so a swap chain handed to it
            // can never be scanned out directly and tearing does nothing there.
            // Full screen therefore uses the popup overlay, which is the only
            // surface that can tear (Phase 3 plan 08 M3).
            if (!_fullscreen && TryCreateCompositionPresenter()) HideVeil();
            else EnsurePopupPresenter();
            FlushStartupFrames();
        }
    }

    /// <summary>
    /// Creates the video swap chain for the WinUI panel. Returns false when the
    /// panel interop is unavailable, so the popup path can still run.
    /// </summary>
    private bool TryCreateCompositionPresenter()
    {
        var (width, height) = CompositionSize();
        var presenter = _openingPresenter?.Take() ?? IntPtr.Zero;
        if (presenter != IntPtr.Zero)
        {
            if (width != _info.Width || height != _info.Height)
                _ = Native.oyna_presenter_resize(presenter, width, height);
        }
        else
        {
            presenter = Native.oyna_presenter_create_composition(
                WinRT.Interop.WindowNative.GetWindowHandle(this),
                width, height, _info.Codec, _info.Width, _info.Height, _info.Fps);
        }
        if (presenter == IntPtr.Zero)
        {
            Log.Write("presenter", $"composition create failed: {Native.LastError()}");
            return false;
        }

        var swapChain = Native.oyna_presenter_swap_chain(presenter);
        if (swapChain == IntPtr.Zero)
        {
            Native.oyna_presenter_destroy(presenter);
            Log.Write("presenter", "composition has no swap chain");
            return false;
        }

        var panelNative = PanelSwapChain.Of(VideoPanel);
        if (panelNative is null || panelNative.SetSwapChain(swapChain) != 0)
        {
            Native.oyna_presenter_destroy(presenter);
            Log.Write("presenter", "SwapChainPanel rejected the swap chain");
            return false;
        }

        _panelNative = panelNative;
        _presenter = presenter;
        _composition = true;
        Log.Write("presenter", $"composition ready {width}x{height}");
        return true;
    }

    private void EnsurePopupPresenter()
    {
        if (!Win32.GetClientRect(WinRT.Interop.WindowNative.GetWindowHandle(this), out var rect))
        {
            return;
        }
        var top = CurrentTopBarHeight();
        var width = Math.Max(2, rect.Width);
        var height = Math.Max(2, rect.Height - top);

        var presenter = Native.oyna_presenter_create(
            WinRT.Interop.WindowNative.GetWindowHandle(this),
            0,
            top,
            width,
            height,
            _info.Codec,
            _info.Width,
            _info.Height,
            _info.Fps);
        if (presenter == IntPtr.Zero)
        {
            var message = Native.LastError();
            MetricsText.Text = Strings.Format("sessionwin.video_failed", message);
            ShowVeil(MetricsText.Text, showSpinner: false);
            Log.Write("presenter", $"create failed: {message}");
            return;
        }
        _presenter = presenter;
        Native.oyna_presenter_bind_session(presenter, _session);
        Log.Write("presenter", "popup overlay created");
    }

    private (int Width, int Height) CompositionSize()
    {
        var scaleX = VideoPanel.CompositionScaleX;
        var scaleY = VideoPanel.CompositionScaleY;
        var width = (int)Math.Round(VideoPanel.ActualWidth * scaleX);
        var height = (int)Math.Round(VideoPanel.ActualHeight * scaleY);
        if (width < 2 || height < 2)
        {
            width = Math.Max(2, (int)_info.Width);
            height = Math.Max(2, (int)_info.Height);
        }
        return (width, height);
    }

    private void UpdateCompositionSize()
    {
        if (!_composition || _presenter == IntPtr.Zero)
        {
            return;
        }
        var (width, height) = CompositionSize();
        _ = Native.oyna_presenter_resize(_presenter, width, height);
    }

    private void VideoPanel_SizeChanged(object sender, SizeChangedEventArgs e)
    {
        if (_drawing) ClearInk();
        lock (_presenterGate)
        {
            UpdateCompositionSize();
        }
    }

    private void UpdatePresenterRect()
    {
        if (_presenter == IntPtr.Zero)
        {
            return;
        }
        lock (_presenterGate)
        {
            if (_presenter == IntPtr.Zero)
            {
                return;
            }
            if (_composition)
            {
                UpdateCompositionSize();
                return;
            }
            if (!Win32.GetClientRect(
                WinRT.Interop.WindowNative.GetWindowHandle(this), out var rect))
            {
                return;
            }
            var top = CurrentTopBarHeight();
            _ = Native.oyna_presenter_set_frame(
                _presenter,
                0,
                top,
                Math.Max(2, rect.Width),
                Math.Max(2, rect.Height - top));
        }
    }

    private void InputLayer_PointerMoved(object sender, PointerRoutedEventArgs e)
    {
        if (_drawing) { DrawAt(e, false); e.Handled = true; return; }
        if (_session == IntPtr.Zero || !_hasInfo)
        {
            return;
        }
        if (_mouseLocked)
        {
            // The cursor is clipped and hidden, so its position says nothing;
            // the motion comes from raw reports instead.
            return;
        }
        var point = e.GetCurrentPoint(VideoPanel);
        var (x, y) = MapPointer(point.Position);
        QueuePointerMove(x, y, _pointerButtons);
    }

    private void InputLayer_PointerPressed(object sender, PointerRoutedEventArgs e)
    {
        if (_drawing) { DrawAt(e, true); e.Handled = true; return; }
        _ = KeySink.Focus(FocusState.Pointer);
        if (!_mouseLocked && ShouldCaptureOnClick())
        {
            // The click both captures and acts: a person aiming at a game does
            // not expect their first shot to be swallowed by the capture.
            LockMouse();
        }
        var properties = e.GetCurrentPoint(VideoPanel).Properties;
        var bit = ButtonBit(properties.PointerUpdateKind);
        _pointerButtons = bit == 0 ? PointerButtons(properties) : (byte)(_pointerButtons | bit);
        InputLayer.CapturePointer(e.Pointer);
        SendPointer(e, 1);
        e.Handled = true;
    }

    private void InputLayer_PointerReleased(object sender, PointerRoutedEventArgs e)
    {
        if (_drawing) { _stroke = null; InputLayer.ReleasePointerCapture(e.Pointer); e.Handled = true; return; }
        var properties = e.GetCurrentPoint(VideoPanel).Properties;
        var bit = ButtonBit(properties.PointerUpdateKind);
        _pointerButtons = bit == 0
            ? PointerButtons(properties)
            : (byte)(_pointerButtons & ~bit);
        SendPointer(e, 2);
        InputLayer.ReleasePointerCapture(e.Pointer);
        e.Handled = true;
    }

    private void InputLayer_PointerWheelChanged(object sender, PointerRoutedEventArgs e)
    {
        if (_drawing) {  e.Handled = true; return; }
        SendPointer(e, 3);
        e.Handled = true;
    }

    private void InputLayer_PointerCaptureLost(object sender, PointerRoutedEventArgs e)
    {
        if (_drawing) { _stroke = null; e.Handled = true; return; }
        _pointerButtons = 0;
    }

    private void SendPointer(PointerRoutedEventArgs e, int action)
    {
        if (_session == IntPtr.Zero || !_hasInfo)
        {
            return;
        }
        if (_mouseLocked)
        {
            // While captured the host is in relative mode: a button or wheel
            // change is a relative event with no motion, and an absolute one
            // would move the game's cursor to wherever the clipped cursor sits.
            SendRelative(0, 0, _pointerButtons);
            return;
        }
        var point = e.GetCurrentPoint(VideoPanel);
        var (x, y) = MapPointer(point.Position);

        if (e.Pointer.PointerDeviceType == Microsoft.UI.Input.PointerDeviceType.Touch)
        {
            var touchAction = action switch
            {
                1 => (byte)0, // Down
                Native.MouseMove => (byte)1, // Move
                2 => (byte)2, // Up
                _ => (byte)1,
            };
            var pressure = (ushort)Math.Clamp(point.Properties.Pressure * 1024f, 0f, 65535f);
            Native.oyna_session_send_touch(_session, point.PointerId, (ushort)x, (ushort)y, touchAction, pressure, 10, 10);
            return;
        }

        if (e.Pointer.PointerDeviceType == Microsoft.UI.Input.PointerDeviceType.Pen)
        {
            var penAction = action switch
            {
                1 => (byte)0, // Down
                Native.MouseMove => (byte)1, // Move
                2 => (byte)2, // Up
                _ => (byte)3, // Hover
            };
            var pressure = (ushort)Math.Clamp(point.Properties.Pressure * 1024f, 0f, 65535f);
            var tiltX = (sbyte)Math.Clamp(point.Properties.XTilt, -90f, 90f);
            var tiltY = (sbyte)Math.Clamp(point.Properties.YTilt, -90f, 90f);
            byte penButtons = 0;
            if (point.Properties.IsBarrelButtonPressed) penButtons |= 0x01;
            if (point.Properties.IsEraser) penButtons |= 0x02;
            Native.oyna_session_send_pen(_session, (ushort)x, (ushort)y, pressure, tiltX, tiltY, penButtons, penAction);
            return;
        }

        var buttons = _pointerButtons;

        short scrollX = 0;
        short scrollY = 0;
        if (action == Native.MouseScroll)
        {
            var delta = (short)Math.Clamp(point.Properties.MouseWheelDelta, short.MinValue, short.MaxValue);
            if (point.Properties.IsHorizontalMouseWheel)
            {
                scrollX = delta;
            }
            else
            {
                scrollY = delta;
            }
        }

        if (action == Native.MouseScroll && scrollY != 0)
        {
            // Plan 12 R1 prototype: shift the last decoded frame now, then
            // let the real frame for this input replace it (opt-in).
            lock (_presenterGate)
            {
                if (_presenter != IntPtr.Zero)
                {
                    Native.oyna_presenter_reproject(_presenter, scrollX, scrollY);
                }
            }
        }

        // A button or wheel event carries its own position, so a queued move
        // would only arrive after it and rewind the cursor.
        _moveTimer.Stop();
        _moveScheduled = false;
        _lastMoveSent = _inputClock.Elapsed;
        SendPointerPacket((ushort)x, (ushort)y, buttons, action, scrollX, scrollY);
    }

    private (int X, int Y) MapPointer(Windows.Foundation.Point position)
    {
        var width = Math.Max(1.0, VideoPanel.ActualWidth);
        var height = Math.Max(1.0, VideoPanel.ActualHeight);
        var x = (int)Math.Round(position.X / width * _info.Width);
        var y = (int)Math.Round(position.Y / height * _info.Height);
        x = Math.Clamp(x, 0, Math.Max(0, _info.Width - 1));
        y = Math.Clamp(y, 0, Math.Max(0, _info.Height - 1));
        return (x, y);
    }

    private static byte ButtonBit(Microsoft.UI.Input.PointerUpdateKind kind) => kind switch
    {
        Microsoft.UI.Input.PointerUpdateKind.LeftButtonPressed or
            Microsoft.UI.Input.PointerUpdateKind.LeftButtonReleased => 1,
        Microsoft.UI.Input.PointerUpdateKind.RightButtonPressed or
            Microsoft.UI.Input.PointerUpdateKind.RightButtonReleased => 2,
        Microsoft.UI.Input.PointerUpdateKind.MiddleButtonPressed or
            Microsoft.UI.Input.PointerUpdateKind.MiddleButtonReleased => 4,
        _ => 0,
    };

    private static byte PointerButtons(Microsoft.UI.Input.PointerPointProperties properties)
    {
        byte buttons = 0;
        if (properties.IsLeftButtonPressed)
        {
            buttons |= 1;
        }
        if (properties.IsRightButtonPressed)
        {
            buttons |= 2;
        }
        if (properties.IsMiddleButtonPressed)
        {
            buttons |= 4;
        }
        return buttons;
    }

    private void QueuePointerMove(int x, int y, byte buttons)
    {
        _pendingMoveX = (ushort)x;
        _pendingMoveY = (ushort)y;
        _pendingMoveButtons = buttons;
        var due = _lastMoveSent + TimeSpan.FromMilliseconds(4);
        var now = _inputClock.Elapsed;
        if (now >= due)
        {
            FlushPointerMove();
            return;
        }
        if (_moveScheduled)
        {
            return;
        }
        _moveScheduled = true;
        _moveTimer.Interval = due - now;
        _moveTimer.Start();
    }

    private void FlushPointerMove()
    {
        _moveTimer.Stop();
        _moveScheduled = false;
        _lastMoveSent = _inputClock.Elapsed;
        SendPointerPacket(
            _pendingMoveX,
            _pendingMoveY,
            _pendingMoveButtons,
            Native.MouseMove,
            0,
            0);
    }

    private void SendPointerPacket(
        ushort x,
        ushort y,
        byte buttons,
        int action,
        short scrollX,
        short scrollY)
    {
        if (_session == IntPtr.Zero)
        {
            return;
        }
        var result = Native.oyna_session_send_pointer(
            _session,
            x,
            y,
            buttons,
            (byte)action,
            scrollX,
            scrollY);
        if (result != Native.Ok)
        {
            Log.Write("input", $"pointer send failed: {result} {Native.LastError()}");
        }
    }

    private void InputLayer_KeyDown(object sender, KeyRoutedEventArgs e)
    {
        if (TryReleaseChord(e))
        {
            e.Handled = true;
            return;
        }
        SendKey(e, true);
    }

    private void InputLayer_KeyUp(object sender, KeyRoutedEventArgs e)
    {
        SendKey(e, false);
    }

    private void SendKey(KeyRoutedEventArgs e, bool down)
    {
        if (_readingPicture) return;
        if (_session == IntPtr.Zero)
        {
            return;
        }
        var keysym = Native.oyna_presenter_keysym((int)e.Key, (int)e.KeyStatus.ScanCode);
        if (keysym == 0)
        {
            return;
        }
        SendKeysym(keysym, down);
        e.Handled = true;
    }

    /// <summary>Sends a key as this PC's keyboard pressed it, mapped for the host.</summary>
    private void SendKeysym(uint keysym, bool down)
    {
        foreach (var (mapped, mappedDown) in _keys.Translate(keysym, down))
        {
            SendRawKeysym(mapped, mappedDown);
        }
    }

    private void SendRawKeysym(uint keysym, bool down)
    {
        if (_session == IntPtr.Zero)
        {
            return;
        }
        _ = Native.oyna_session_send_key(_session, down ? 1 : 0, keysym);
    }

    // ---- File drop (plan 06 M5) -------------------------------------------

    private void Root_DragEnter(object sender, DragEventArgs e) => ShowDropTarget(e);

    private void Root_DragOver(object sender, DragEventArgs e) => ShowDropTarget(e);

    private void Root_DragLeave(object sender, DragEventArgs e)
    {
        DropOverlay.Visibility = Visibility.Collapsed;
    }

    private void ShowDropTarget(DragEventArgs e)
    {
        if (_session == IntPtr.Zero ||
            !e.DataView.Contains(StandardDataFormats.StorageItems))
        {
            e.AcceptedOperation = DataPackageOperation.None;
            return;
        }
        e.AcceptedOperation = DataPackageOperation.Copy;
        if (e.DragUIOverride is not null)
        {
            e.DragUIOverride.Caption = Strings.Get("sessionwin.drop_caption");
            e.DragUIOverride.IsCaptionVisible = true;
        }
        DropOverlay.Visibility = Visibility.Visible;
        e.Handled = true;
    }

    private async void Root_Drop(object sender, DragEventArgs e)
    {
        DropOverlay.Visibility = Visibility.Collapsed;
        e.Handled = true;
        if (_session == IntPtr.Zero || !e.DataView.Contains(StandardDataFormats.StorageItems))
        {
            return;
        }
        var deferral = e.GetDeferral();
        try
        {
            var items = await e.DataView.GetStorageItemsAsync();
            var paths = new List<string>();
            foreach (var item in items)
            {
                if (item is StorageFile file && !string.IsNullOrEmpty(file.Path))
                {
                    paths.Add(file.Path);
                }
            }
            if (paths.Count == 0)
            {
                ShowFileStatus(Strings.Get("sessionwin.no_folders"));
                return;
            }
            SendDroppedFiles(paths);
        }
        catch (Exception error)
        {
            Log.Write("files", $"drop failed: {error}");
            ShowFileStatus(Strings.Format("sessionwin.drop_read_failed", error.Message));
        }
        finally
        {
            deferral.Complete();
        }
    }

    private void SendDroppedFiles(List<string> paths)
    {
        if (_session == IntPtr.Zero)
        {
            return;
        }
        var pointers = new IntPtr[paths.Count];
        try
        {
            for (var index = 0; index < paths.Count; index++)
            {
                pointers[index] = Marshal.StringToCoTaskMemUTF8(paths[index]);
            }
            int result;
            unsafe
            {
                fixed (IntPtr* array = pointers)
                {
                    result = Native.oyna_session_send_files(
                        _session, (IntPtr)array, (nuint)pointers.Length);
                }
            }
            if (result != Native.Ok)
            {
                ShowFileStatus(Native.LastError());
                return;
            }
            FileStatusPanel.Visibility = Visibility.Visible;
            CancelFilesButton.Visibility = Visibility.Visible;
            FileStatusText.Text = paths.Count == 1
                ? Strings.Get("sessionwin.sending_one")
                : Strings.Format("sessionwin.sending_many", paths.Count);
            _fileTimer.Start();
            Log.Write("files", $"offered {paths.Count} file(s)");
        }
        finally
        {
            // The DLL copies the paths while starting the transfer, so the
            // buffers can go as soon as the call returns.
            foreach (var pointer in pointers)
            {
                if (pointer != IntPtr.Zero)
                {
                    Marshal.FreeCoTaskMem(pointer);
                }
            }
        }
    }

    private void PollFiles()
    {
        if (_session == IntPtr.Zero)
        {
            _fileTimer.Stop();
            return;
        }
        var result = Native.oyna_session_file_progress(_session, out var progress);
        if (result == 1)
        {
            FileStatusPanel.Visibility = Visibility.Visible;
            CancelFilesButton.Visibility = Visibility.Visible;
            if (progress.TotalBytes > 0)
            {
                var percent = Math.Clamp(
                    (int)(progress.SentBytes * 100 / progress.TotalBytes), 0, 100);
                FileStatusText.Text = progress.Files == 1
                    ? Strings.Format("sessionwin.sending_one_pct", percent)
                    : Strings.Format("sessionwin.sending_many_pct", progress.Files, percent);
            }
            else
            {
                FileStatusText.Text = Strings.Get("sessionwin.sending");
            }
            return;
        }
        if (result != 2)
        {
            _fileTimer.Stop();
            return;
        }
        _fileTimer.Stop();
        CancelFilesButton.Visibility = Visibility.Collapsed;
        var detail = Marshal.PtrToStringUTF8(Native.oyna_session_file_detail(_session));
        FileStatusText.Text = string.IsNullOrEmpty(detail)
            ? Strings.Get("sessionwin.files_done")
            : detail;
        ShowContinuityToast(FileStatusText.Text);
        Log.Write("files", FileStatusText.Text);
    }

    private void CancelFiles_Click(object sender, RoutedEventArgs e)
    {
        if (_session == IntPtr.Zero)
        {
            return;
        }
        if (Native.oyna_session_cancel_files(_session) != Native.Ok)
        {
            FileStatusText.Text = Native.LastError();
            return;
        }
        FileStatusText.Text = Strings.Get("sessionwin.cancelling");
        CancelFilesButton.Visibility = Visibility.Collapsed;
    }

    private void ShowFileStatus(string text)
    {
        FileStatusPanel.Visibility = Visibility.Visible;
        CancelFilesButton.Visibility = Visibility.Collapsed;
        FileStatusText.Text = text;
    }

    /// Runs work from a session callback on the UI thread, unless the window
    /// has closed by then: a state or notice that was already queued must not
    /// touch a closed window.
    private void Post(Action action)
    {
        DispatcherQueue.TryEnqueue(() =>
        {
            if (Volatile.Read(ref _windowClosed) == 0)
            {
                action();
            }
        });
    }

    private void Cleanup()
    {
        Interlocked.Exchange(ref _stopped, 1);
        _metricsTimer.Stop();
        _fileTimer.Stop();
        _decodeWatchTimer.Stop();
        _modeChipTimer.Stop();
        _moveTimer.Stop();
        _rawMouseTimer.Stop();
        _topBarHideTimer.Stop();
        _reconnectGraceTimer.Stop();
        _reconnectLongWaitTimer.Stop();
        _continuityToastTimer.Stop();
        _moveScheduled = false;
        ReleaseMouse();
        // The session is over: the next one starts with the rule in charge and
        // with nothing known about its host's cursor.
        _cursorReported = false;
        _cursorCaptured = false;
        _manualRelativeOverride = null;
        _rawMouseInput?.Dispose();
        _rawMouseInput = null;
        _systemKeys?.Dispose();
        _systemKeys = null;
        // The pads detach through the session and their polling thread reads
        // it, so they stop before the session is freed.
        _controllers?.Dispose();
        _controllers = null;
        if (_session != IntPtr.Zero)
        {
            // Returns once no callback is running and starts none after it,
            // so the presenter and the handle below can go.
            Native.oyna_session_free(_session);
            _session = IntPtr.Zero;
        }
        lock (_presenterGate)
        {
            DiscardOpeningPresenter();
            _startupFrames = null;
            if (_presenter != IntPtr.Zero)
            {
                if (_composition && _panelNative is not null)
                {
                    _ = _panelNative.SetSwapChain(IntPtr.Zero);
                    _panelNative = null;
                }
                ReportStartupBeforeDestroy();
                Native.oyna_presenter_destroy(_presenter);
                _presenter = IntPtr.Zero;
            }
            _composition = false;
        }
        _audio.Dispose();
        FreeHandle();
    }

    /// Says what probably happened. A device that accepted the connection and
    /// never answered is awake and reachable: it is waiting for a person (a
    /// consent or Windows Hello prompt), so "could not connect" and the raw
    /// protocol text sent people looking in the wrong place.
    private static string FriendlyConnectError(string technical)
    {
        var text = technical.ToLowerInvariant();
        if (text.Contains("certificate") || text.Contains("tls") || text.Contains("handshake failed"))
        {
            return Strings.Get("sessionwin.err_tls");
        }
        if (text.Contains("timed out") || text.Contains("timeout"))
        {
            return Strings.Get("sessionwin.err_timeout");
        }
        if (text.Contains("reset") || text.Contains("broken pipe") || text.Contains("aborted") || text.Contains("closed"))
        {
            return Strings.Get("sessionwin.err_dropped");
        }
        if (text.Contains("did not answer the handshake"))
        {
            return Strings.Get("sessionwin.err_no_answer");
        }
        if (text.Contains("actively refused") || text.Contains("connection refused") || text.Contains("10061"))
        {
            return Strings.Get("session.sharing_off");
        }
        if (text.Contains("refused") || text.Contains("not trusted"))
        {
            return Strings.Get("sessionwin.err_refused");
        }
        return Strings.Get("sessionwin.err_unreachable");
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
        if (_drawing) ToggleDrawing();
        Interlocked.Exchange(ref _windowClosed, 1);
        Interlocked.Exchange(ref _stopped, 1);
        _metricsTimer.Stop();
        _fileTimer.Stop();
        _decodeWatchTimer.Stop();
        _modeChipTimer.Stop();
        _moveTimer.Stop();
        _rawMouseTimer.Stop();
        _topBarHideTimer.Stop();
        _reconnectGraceTimer.Stop();
        _reconnectLongWaitTimer.Stop();
        _continuityToastTimer.Stop();
        _moveScheduled = false;
        ReleaseMouse();
        _rawMouseInput?.Dispose();
        _rawMouseInput = null;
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
            packet.SampleRate,
            packet.LostBefore,
            packet.SamplesPerFrame,
            packet.Channels,
            packet.Encoding);
    }

    // Called with _presenterGate held so a new frame cannot overtake the keyframe.
    private unsafe void FlushStartupFrames()
    {
        if (_presenter == IntPtr.Zero || _startupFrames is not { } startup) return;
        _startupFrames = null;
        foreach (var frame in startup.Frames)
        {
            fixed (byte* bytes = frame.Data)
            {
                _ = Native.oyna_presenter_push(_presenter, bytes, (nuint)frame.Data.Length,
                    frame.Pts, frame.Keyframe ? 1 : 0);
            }
        }
        if (startup.NeedsKeyframe && _session != IntPtr.Zero)
            _ = Native.oyna_session_request_keyframe(_session);
    }

    private unsafe void Push(AccessUnit unit)
    {
        if (Volatile.Read(ref _stopped) != 0)
        {
            return;
        }
        if (Interlocked.Read(ref _videoAt) == 0)
            Interlocked.CompareExchange(ref _videoAt, Stopwatch.GetTimestamp(), 0);
        lock (_presenterGate)
        {
            if (_startupFrames is { } startup)
            {
                // Validate the native length before constructing a span or copying.
                ReadOnlySpan<byte> data = unit.Len <= StartupFrames.ByteLimit
                    ? new ReadOnlySpan<byte>(unit.Data, (int)unit.Len) : default;
                startup.Add(data, unit.PtsUs, unit.Keyframe != 0);
                return;
            }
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

    /// Sends what this PC's clipboard holds, text or a picture, to My Device
    /// when the person comes back to the session, unless the two share it already.
    private async Task PushLocalClipboardAsync()
    {
        if (!_isStreaming || _session == IntPtr.Zero)
        {
            return;
        }
        try
        {
            var view = Clipboard.GetContent();
            if (!view.Contains(StandardDataFormats.Text))
            {
                // Read and sent by the library, which knows a picture it has
                // sent or received already. Not available: only text over there.
                if (view.AvailableFormats.Any(format => format is "Bitmap" or "PNG" or "DeviceIndependentBitmap") &&
                    Native.oyna_session_send_clipboard_picture(_session) == Native.Ok)
                {
                    _lastClipboardText = null;
                }
                return;
            }
            var text = await view.GetTextAsync();
            if (string.IsNullOrEmpty(text) || text == _lastClipboardText || _session == IntPtr.Zero)
            {
                return;
            }
            _lastClipboardText = text;
            if (Native.oyna_session_send_clipboard(_session, text) != Native.Ok)
            {
                Log.Write("clipboard", "the clipboard was not sent (too large or the session closed)");
            }
        }
        catch (Exception error)
        {
            Log.Write("clipboard", error.Message);
        }
    }

    private void ShowClipboard(string text)
    {
        // Empty means nothing to paste over there; keep what is here.
        if (text.Length == 0 || text == _lastClipboardText)
        {
            return;
        }
        _lastClipboardText = text;
        try
        {
            var package = new DataPackage();
            package.SetText(text);
            Clipboard.SetContent(package);
            Clipboard.Flush();
            ShowContinuityToast(Strings.Get("session.clipboard_synced"));
        }
        catch (Exception error)
        {
            Log.Write("clipboard", error.Message);
        }
    }

    /// Reads the session's mode, remembering it for the auto-relative rule.
    ///
    /// The rule needs the mode even when the switch is hidden, and a failed read
    /// must not leave a stale mode deciding whether to capture the mouse.
    private bool TryReadMode(out int mode, out int pinned)
    {
        mode = Native.ModeDesk;
        pinned = 0;
        if (_session == IntPtr.Zero ||
            Native.oyna_session_mode(_session, out mode, out pinned) != Native.Ok)
        {
            return false;
        }
        _mode = mode;
        return true;
    }

    /// Reads the session's mode and shows it (Phase 3 plan 02 M3).
    ///
    /// The switch is hidden until the host advertises the `game` capability: a
    /// host that cannot apply the settings must not be asked to.
    private void UpdateModeUi()
    {
        var known = TryReadMode(out var mode, out var pinned);
        if (_session == IntPtr.Zero ||
            Native.oyna_session_game_capability(_session) == 0 ||
            !known)
        {
            ModeSwitch.Visibility = Visibility.Collapsed;
            return;
        }
        ModeSwitch.Visibility = Visibility.Visible;
        _modeUpdating = true;
        try
        {
            // "Auto" is not a mode: it is the absence of a pin. The three
            // buttons are therefore (pinned desk, pinned game, unpinned).
            DeskModeButton.IsChecked = pinned != 0 && mode == Native.ModeDesk;
            GameModeButton.IsChecked = pinned != 0 && mode == Native.ModeGame;
            AutoModeButton.IsChecked = pinned == 0;
        }
        finally
        {
            _modeUpdating = false;
        }
    }

    /// Shows the chip for an automatic switch, and updates the switch itself.
    private void ShowModeChange(int mode, int source)
    {
        _mode = mode;
        // The manual choice is scoped to the mode it was made in: a person who
        // locked the pointer for a game should not find the desktop captured
        // when the game exits, nor the game unlocked by an old desk choice.
        _manualRelativeOverride = null;
        UpdateModeUi();
        ApplyTearing();
        ApplyAutoRelative();
        // A person's own choice needs no chip: they just pressed the button.
        if (source == Native.ModeSourceManual)
        {
            return;
        }
        ModeChipText.Text = mode == Native.ModeGame ? Strings.Get("sessionwin.mode_chip") : Strings.Get("sessionwin.desk_mode_chip");
        ModeChip.Visibility = Visibility.Visible;
        _modeChipTimer.Stop();
        _modeChipTimer.Start();
    }

    private void FullScreen_Click(object sender, RoutedEventArgs e) => SetFullscreen(!_fullscreen);

    private void FullScreenAccelerator_Invoked(KeyboardAccelerator sender,
                                               KeyboardAcceleratorInvokedEventArgs args)
    {
        args.Handled = true;
        SetFullscreen(!_fullscreen);
    }

    private void ExitFullScreenAccelerator_Invoked(KeyboardAccelerator sender,
                                                   KeyboardAcceleratorInvokedEventArgs args)
    {
        if (!_fullscreen)
        {
            return;
        }
        args.Handled = true;
        SetFullscreen(false);
    }

    /// <summary>
    /// Enters or leaves full screen, and rebuilds the surface for it.
    ///
    /// The surface changes because the two are not interchangeable: a
    /// SwapChainPanel is composed by DWM, so a swap chain handed to it can never
    /// be scanned out directly and tearing does nothing. The popup overlay is a
    /// child window whose flip-model chain can be, which is what lets G-Sync and
    /// FreeSync follow our presents (Phase 3 plan 08 M3).
    /// </summary>
    private void SetFullscreen(bool on)
    {
        if (_fullscreen == on)
        {
            return;
        }
        _fullscreen = on;
        try
        {
            AppWindow.SetPresenter(on
                ? AppWindowPresenterKind.FullScreen
                : AppWindowPresenterKind.Default);
        }
        catch (Exception error)
        {
            Log.Write("session", $"full screen failed: {error.Message}");
            _fullscreen = false;
        }
        UpdateScreenAction();
        // Full screen always hides the bar; windowed goes back to the person's
        // own choice in More.
        _autoHideTopBar = _fullscreen || AutoHideButton.IsChecked == true;
        if (_autoHideTopBar)
        {
            ScheduleTopBarHide();
        }
        else
        {
            _topBarHideTimer.Stop();
            SetTopBarVisible(true);
        }
        RebuildPresenterForSurface();
        ApplyTearing();
    }

    /// <summary>
    /// Destroys the presenter and lets <see cref="EnsurePresenter"/> build the
    /// one this window state needs. Safe against the video callback: the push
    /// path holds the same gate and re-reads the handle every frame.
    /// </summary>
    private void RebuildPresenterForSurface()
    {
        if (!_hasInfo || _session == IntPtr.Zero)
        {
            return;
        }
        lock (_presenterGate)
        {
            if (_presenter == IntPtr.Zero)
            {
                return;
            }
            if (_composition && _panelNative is not null)
            {
                _ = _panelNative.SetSwapChain(IntPtr.Zero);
                _panelNative = null;
            }
            ReportStartupBeforeDestroy();
            Native.oyna_presenter_destroy(_presenter);
            _presenter = IntPtr.Zero;
            _composition = false;
        }
        EnsurePresenter();
    }

    /// <summary>
    /// Asks the shared rule whether this session may tear, and tells the
    /// presenter. The rule is Rust, so the Tauri and WinUI shells cannot
    /// disagree about when tearing is allowed.
    /// </summary>
    private void ApplyTearing()
    {
        if (_presenter == IntPtr.Zero)
        {
            return;
        }
        var game = 0;
        if (_session != IntPtr.Zero &&
            Native.oyna_session_mode(_session, out var mode, out _) == Native.Ok)
        {
            game = mode == Native.ModeGame ? 1 : 0;
        }
        var decision = Native.oyna_presenter_tearing_decision(
            game, _fullscreen ? 1 : 0, _tearingEnabled ? 1 : 0);
        _ = Native.oyna_presenter_set_tearing(_presenter, decision == 0 ? 1 : 0);
        var active = Native.oyna_presenter_tearing_active(_presenter) != 0;
        Log.Write("presenter",
            $"tearing: decision {decision}, active {active}, full screen {_fullscreen}, game {game}");
        // The note is only worth the pixels when the person is in full screen:
        // that is the only place the answer can surprise them.
        if (!_fullscreen)
        {
            TearingNote.Visibility = Visibility.Collapsed;
            return;
        }
        TearingNote.Text = decision switch
        {
            0 when active => Strings.Get("sessionwin.tearing_on"),
            0 => Strings.Get("sessionwin.tearing_cannot"),
            1 => Strings.Get("sessionwin.tearing_off"),
            2 => Strings.Get("sessionwin.tearing_needs_fs"),
            _ => Strings.Get("sessionwin.tearing_game"),
        };
        TearingNote.Visibility = Visibility.Visible;
    }

    private void DeskMode_Checked(object sender, RoutedEventArgs e) => ChooseMode(Native.ModeDesk);

    private void GameMode_Checked(object sender, RoutedEventArgs e) => ChooseMode(Native.ModeGame);

    private void AutoMode_Checked(object sender, RoutedEventArgs e)
    {
        if (_modeUpdating || _session == IntPtr.Zero)
        {
            return;
        }
        if (Native.oyna_session_clear_mode_pin(_session) != Native.Ok)
        {
            // Nothing was pinned, or the host stopped offering game mode: put
            // the switch back where the session actually is.
            UpdateModeUi();
            return;
        }
        Log.Write("session", "mode handed back to the automatic sources");
    }

    private void ChooseMode(int mode)
    {
        if (_modeUpdating || _session == IntPtr.Zero)
        {
            return;
        }
        if (Native.oyna_session_set_mode(_session, mode) != Native.Ok)
        {
            // The host refused, or the request changed nothing: show the truth
            // rather than the button the person pressed.
            UpdateModeUi();
            return;
        }
        Log.Write("session", mode == Native.ModeGame ? "game mode pinned" : "desk mode pinned");
    }

    private void ModeChipUndo_Click(object sender, RoutedEventArgs e)
    {
        _modeChipTimer.Stop();
        ModeChip.Visibility = Visibility.Collapsed;
        if (_session == IntPtr.Zero)
        {
            return;
        }
        // Undo pins desk mode, which is what stops the same automatic source
        // from switching again a second later.
        if (Native.oyna_session_set_mode(_session, Native.ModeDesk) != Native.Ok)
        {
            UpdateModeUi();
            return;
        }
        Log.Write("session", "automatic mode change undone");
    }

    // ---- Mouse capture (plan 07 M2/M6) ------------------------------------

    /// True when a click into the picture should capture the mouse.
    ///
    /// Once the host has told us what its cursor is doing (or the person made a
    /// choice), the shared Rust rule decides: a game that took the mouse locks
    /// it, a desktop does not. A host that never reports keeps the old
    /// game-mode click-to-lock, because it has no cursor capability to report.
    private bool ShouldCaptureOnClick()
    {
        if (!TryReadMode(out var mode, out _))
        {
            return false;
        }
        if (_cursorReported || _manualRelativeOverride is not null)
        {
            return AutoRelativeDesired();
        }
        return mode == Native.ModeGame;
    }

    /// What [oyna_auto_relative] says about this session right now.
    ///
    /// The rule itself lives in Rust (`crates/viewer/src/input.rs`) so WinUI,
    /// Mac, iPad and Android cannot disagree about when to lock.
    private bool AutoRelativeDesired()
    {
        if (_session == IntPtr.Zero)
        {
            return false;
        }
        var manual = _manualRelativeOverride switch
        {
            true => Native.RelativeManualOn,
            false => Native.RelativeManualOff,
            null => Native.RelativeManualAuto,
        };
        return Native.oyna_auto_relative(_cursorCaptured ? 1 : 0, _mode, manual) != 0;
    }

    /// Asks the host what its cursor is doing, once after connecting.
    ///
    /// The callback only fires on a change, so a game that took the mouse before
    /// this shell started listening would be missed. A `0` answer is also what a
    /// host without the `cursor` capability says, so it is not treated as proof
    /// that the host reports; only a capture is.
    private void RefreshCursorState()
    {
        if (_session == IntPtr.Zero)
        {
            return;
        }
        var captured = Native.oyna_session_cursor_captured(_session);
        if (captured <= 0)
        {
            return;
        }
        _cursorReported = true;
        HandleCursorCaptured(true);
    }

    /// The host's game took or released the mouse. UI thread.
    private void HandleCursorCaptured(bool captured)
    {
        _cursorReported = true;
        _cursorCaptured = captured;
        Log.Write(
            "input",
            captured
                ? $"host captured the cursor; mode {_mode}, manual {ManualRelativeName()}"
                : $"host released the cursor; manual {ManualRelativeName()}");
        ApplyAutoRelative();
    }

    /// Locks or releases the mouse so it agrees with the rule.
    ///
    /// A background window never auto-locks: the capture is dropped when the
    /// foreground is lost, and taking it back from a window the person is not
    /// using would trap their cursor. The next click into the picture locks it,
    /// because [ShouldCaptureOnClick] asks the same rule.
    private void ApplyAutoRelative()
    {
        if (_session == IntPtr.Zero)
        {
            return;
        }
        if (!AutoRelativeDesired())
        {
            ReleaseMouse();
            return;
        }
        if (!_windowActive && !_mouseLocked)
        {
            return;
        }
        if (!LockMouse() && _manualRelativeOverride is not null)
        {
            // The person asked for this and the window could not deliver it:
            // hand the decision back rather than leaving a switch that claims a
            // state the window is not in.
            _manualRelativeOverride = null;
        }
    }

    private string ManualRelativeName() => _manualRelativeOverride switch
    {
        true => "on",
        false => "off",
        null => "auto",
    };

    private void MouseLock_Click(object sender, RoutedEventArgs e)
    {
        if (_mouseLocked)
        {
            // A person releasing the mouse is a manual choice: the host's next
            // cursor report must not take it straight back.
            _manualRelativeOverride = false;
            ReleaseMouse();
            return;
        }
        _manualRelativeOverride = true;
        if (!LockMouse())
        {
            _manualRelativeOverride = null;
        }
    }

    private bool LockMouse()
    {
        if (_drawing) return false;
        if (_mouseLocked)
        {
            return true;
        }
        if (_session == IntPtr.Zero)
        {
            return false;
        }
        if (_rawMouseInput is null || !_rawMouseInput.Lock())
        {
            ShowNotice(Strings.Get("sessionwin.mouse_capture_failed"));
            return false;
        }
        _mouseLocked = true;
        MouseLockHint.Visibility = Visibility.Visible;
        UpdateMouseLockButton();
        return true;
    }

    private void ReleaseMouse()
    {
        if (!_mouseLocked)
        {
            return;
        }
        _mouseLocked = false;
        _rawMouseTimer.Stop();
        _rawMouseInput?.Release();
        MouseLockHint.Visibility = Visibility.Collapsed;
        UpdateMouseLockButton();
    }

    /// The capture ended without this window asking: focus loss, or the window
    /// going away. The clip is already released, so only the UI catches up.
    private void OnMouseLockLost()
    {
        _mouseLocked = false;
        // The capture ended because the foreground was lost, so nothing may
        // take it back until the person returns (Window.Activated).
        _windowActive = false;
        _rawMouseTimer.Stop();
        MouseLockHint.Visibility = Visibility.Collapsed;
        UpdateMouseLockButton();
    }

    private void UpdateMouseLockButton()
    {
        MouseLockButton.Content = _mouseLocked ? Strings.Get("sessionwin.mouse_unlock") : Strings.Get("sessionwin.mouse_lock");
        AutomationProperties.SetName(
            MouseLockButton,
            _mouseLocked
                ? Strings.Get("sessionwin.mouse_unlock_a11y")
                : Strings.Get("sessionwin.mouse_lock_a11y"));
    }

    private void ScheduleRawFlush()
    {
        if (!_rawMouseTimer.IsEnabled)
        {
            _rawMouseTimer.Start();
        }
    }

    private void FlushRawMouse()
    {
        _rawMouseTimer.Stop();
        if (_session == IntPtr.Zero || _rawMouseInput is null)
        {
            return;
        }
        if (!_rawMouseInput.TryTake(out var dx, out var dy))
        {
            return;
        }
        if (!SendRelative(dx, dy, _pointerButtons))
        {
            return;
        }
        if (_rawMouseInput.HasPending)
        {
            _rawMouseTimer.Start();
        }
    }

    private bool SendRelative(short dx, short dy, byte buttons)
    {
        if (_session == IntPtr.Zero)
        {
            return false;
        }
        var result = Native.oyna_session_send_relative(_session, dx, dy, buttons);
        if (result != Native.Ok)
        {
            Log.Write("input", $"relative send failed: {result} {Native.LastError()}");
            return false;
        }
        return true;
    }

    /// Ctrl+Alt is the plan's release chord. Esc alone is left to the game.
    private bool TryReleaseChord(KeyRoutedEventArgs e)
    {
        if (!_mouseLocked)
        {
            return false;
        }
        var control = Microsoft.UI.Input.InputKeyboardSource
            .GetKeyStateForCurrentThread(VirtualKey.Control);
        var menu = Microsoft.UI.Input.InputKeyboardSource
            .GetKeyStateForCurrentThread(VirtualKey.Menu);
        var controlDown = control.HasFlag(Windows.UI.Core.CoreVirtualKeyStates.Down);
        var menuDown = menu.HasFlag(Windows.UI.Core.CoreVirtualKeyStates.Down);
        var chord = (e.Key == VirtualKey.Menu && controlDown) ||
            (e.Key == VirtualKey.Control && menuDown);
        if (!chord)
        {
            return false;
        }
        // Releasing is a manual choice, so a host that is still capturing must
        // not lock it again on the next cursor report.
        _manualRelativeOverride = false;
        ReleaseMouse();
        return true;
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
        window.Post(() => window.HandleState(state, text));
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
        var first = Interlocked.CompareExchange(ref window._streamAt, Stopwatch.GetTimestamp(), 0) == 0;
        // Frames following this ACK belong to the new decoder, even if a
        // presenter for the previous stream is still active on the UI thread.
        StartupFrames incoming;
        var copy = *info;
        Task<IntPtr>? creation = null;
        lock (window._presenterGate)
        {
            if (Volatile.Read(ref window._stopped) != 0) return;
            if (first && !window._fullscreen)
            {
                creation = Task.Run(() => PrepareComposition(copy));
                window._openingPresenter = new OpeningPresenter(creation, Native.oyna_presenter_destroy);
            }
            if (!first)
            {
                window.DiscardOpeningPresenter();
                window._startupFrames = new StartupFrames();
            }
            incoming = window._startupFrames ??= new StartupFrames();
        }
        if (creation != null)
            _ = window.AttachWhenReadyAsync(copy, incoming, creation);
        else
            window.Post(() => window.HandleInfo(copy, incoming));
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
        window.Post(() => window.ShowClipboard(copy));
    }

    /// <summary>The library put the other device's picture on this PC's clipboard.</summary>
    [UnmanagedCallersOnly(CallConvs = [typeof(CallConvCdecl)])]
    private static unsafe void OnClipboardPicture(void* userData)
    {
        var window = WindowFor(userData);
        window?.Post(() =>
        {
            window._lastClipboardText = null;
            window.ShowContinuityToast(Strings.Get("session.clipboard_synced"));
        });
    }

    [UnmanagedCallersOnly(CallConvs = [typeof(CallConvCdecl)])]
    private static unsafe void OnMode(void* userData, int mode, int source)
    {
        var window = WindowFor(userData);
        if (window is null)
        {
            return;
        }
        window.Post(() => window.ShowModeChange(mode, source));
    }

    [UnmanagedCallersOnly(CallConvs = [typeof(CallConvCdecl)])]
    private static unsafe void OnCursorCaptured(void* userData, int captured)
    {
        var window = WindowFor(userData);
        if (window is null)
        {
            return;
        }
        window.Post(() => window.HandleCursorCaptured(captured != 0));
    }

    [UnmanagedCallersOnly(CallConvs = [typeof(CallConvCdecl)])]
    private static unsafe void OnRumble(void* userData, byte pad, ushort low, ushort high)
    {
        // The pad's motors are driven from the polling thread, not the UI
        // thread: `Gamepad.Vibration` is safe to set from any thread and a
        // rumble that waited for the dispatcher would arrive late.
        WindowFor(userData)?._controllers?.Rumble(pad, low, high);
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
        window.Post(() => window.ShowNotice(copy));
    }
}
