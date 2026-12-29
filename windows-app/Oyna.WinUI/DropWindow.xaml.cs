using System.Diagnostics;
using Microsoft.UI.Input;
using Microsoft.UI.Windowing;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Automation.Peers;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Input;
using Microsoft.UI.Xaml.Media;
using Windows.Graphics;
using Windows.UI.ViewManagement;

namespace Oyna.WinUI;

/// <summary>
/// One Drop on this screen, from the first light to the last word. It shows
/// what <see cref="DropCenter"/> tells it and passes the person's hand on; how
/// everything moves is decided in Rust.
/// </summary>
public sealed partial class DropWindow : Window
{
    private const int WidthDip = 460;
    private const int HeightDip = 760;
    private const int GapDip = 12;

    private readonly DropSide _side;
    private readonly Stopwatch _clock = Stopwatch.StartNew();
    private IntPtr _stage;
    private ISwapChainPanelNative? _panel;
    private TimeSpan _lastFrame;
    private bool _moving;
    private bool _letGoSends;
    private double _unit = 300;

    private string _peer = string.Empty;
    private string _title = string.Empty;
    private string _detail = string.Empty;
    private bool _asks;
    private bool _isOver;
    private double _share;
    private bool _closed;

    internal DropWindow(DropSide side)
    {
        _side = side;
        InitializeComponent();
        SendButton.IsEnabled = false;
        Title = "Oyna";
        WindowIcon.Apply(AppWindow);
        var presenter = OverlappedPresenter.Create();
        presenter.IsAlwaysOnTop = true;
        presenter.IsResizable = false;
        presenter.IsMaximizable = false;
        presenter.IsMinimizable = false;
        presenter.SetBorderAndTitleBar(true, false);
        AppWindow.SetPresenter(presenter);
        AppWindow.IsShownInSwitchers = side == DropSide.Sender;
        // Alt+F4 is Cancel.
        AppWindow.Closing += (_, args) =>
        {
            args.Cancel = !_closed;
            if (!_closed)
            {
                Left?.Invoke();
            }
        };
        OpenStage();
        ShowWords();
    }

    internal event Action<DropCues>? Cue;

    internal event Action<DropFrame>? Moved;

    internal event Action<bool>? Answered;

    internal event Action<DropDevice>? Chosen;

    internal event Action? Left;

    /// <summary>The devices to choose from, asked for when the list opens.</summary>
    internal Func<IReadOnlyList<DropDevice>> Devices { get; init; } = () => [];

    internal DropPhase Phase { get; private set; }

    /// <summary>The other device, or empty while the nearest one is looked for.</summary>
    internal string Peer
    {
        get => _peer;
        set => Change(ref _peer, value);
    }

    /// <summary>The person has to say yes first.</summary>
    internal bool Asks
    {
        get => _asks;
        set => Change(ref _asks, value);
    }

    /// <summary>Nothing more will happen, except that it goes away.</summary>
    internal bool IsOver
    {
        get => _isOver;
        set => Change(ref _isOver, value);
    }

    /// <summary>How much of the files is through, 0 to 1.</summary>
    internal double Share
    {
        get => _share;
        set => Change(ref _share, value);
    }

    internal void Tell(string title, string detail = "")
    {
        if (_title == title && _detail == detail)
        {
            return;
        }
        (_title, _detail) = (title, detail);
        ShowWords();
        if (title.Length > 0 && FrameworkElementAutomationPeer.CreatePeerForElement(TitleText) is { } voice)
        {
            voice.RaiseNotificationEvent(
                AutomationNotificationKind.ActionCompleted,
                AutomationNotificationProcessing.MostRecent,
                detail.Length == 0 ? title : $"{title}. {detail}",
                "OynaDrop");
        }
    }

    /// <summary>What to choose from has changed.</summary>
    internal void DevicesChanged() => ShowWords();

    // MARK: Where it is

    /// <summary>In the middle for the person who sends; at the edge the light comes from for one who gets.</summary>
    internal void Open()
    {
        var hwnd = WinRT.Interop.WindowNative.GetWindowHandle(this);
        // The screen the person is looking at.
        var front = Win32.GetForegroundWindow();
        var there = Microsoft.UI.Win32Interop.GetWindowIdFromWindow(front == IntPtr.Zero ? hwnd : front);
        var area = DisplayArea.GetFromWindowId(there, DisplayAreaFallback.Primary).WorkArea;
        // Moved first, so the size is in that screen's pixels.
        AppWindow.Move(new PointInt32(area.X, area.Y));
        var dpi = Win32.GetDpiForWindow(hwnd);
        var scale = dpi == 0 ? 1.0 : dpi / 96.0;
        var gap = (int)Math.Round(GapDip * scale);
        var width = Math.Min(area.Width - (2 * gap), (int)Math.Round(WidthDip * scale));
        var height = Math.Min(area.Height - (2 * gap), (int)Math.Round(HeightDip * scale));
        var x = area.X + ((area.Width - width) / 2);
        var y = _side == DropSide.Sender
            ? area.Y + ((area.Height - height) / 2)
            : area.Y + area.Height - height - gap;
        _unit = UnitDips(hwnd, scale);
        AppWindow.MoveAndResize(new RectInt32(x, y, width, height));
        if (_side == DropSide.Sender)
        {
            Activate();
            _ = Win32.SetForegroundWindow(hwnd);
        }
        else
        {
            AppWindow.Show(false);
        }
        Wake();
    }

    /// <summary>The ring has the same real size on both devices, as far as this screen tells the truth about its own.</summary>
    private static double UnitDips(IntPtr hwnd, double scale)
    {
        var dotsPerInch = Win32.GetPhysicalDpi(hwnd);
        return dotsPerInch < 50
            ? 300
            : Math.Clamp(dotsPerInch / 25.4 * Native.oyna_drop_unit_mm() / scale, 240, 420);
    }

    internal void CloseForGood()
    {
        if (_closed)
        {
            return;
        }
        _closed = true;
        Rest();
        if (_panel is not null)
        {
            _ = _panel.SetSwapChain(IntPtr.Zero);
            _panel = null;
        }
        if (_stage != IntPtr.Zero)
        {
            Native.oyna_drop_stage_free(_stage);
            _stage = IntPtr.Zero;
        }
        Close();
    }

    // MARK: The picture

    private void OpenStage()
    {
        var calm = new UISettings().AnimationsEnabled ? 0 : 1;
        _stage = Native.oyna_drop_stage_new((int)_side, calm, out var error);
        if (_stage == IntPtr.Zero)
        {
            // The words and buttons do the same without it.
            Log.Write("drop", $"nothing can be drawn ({error}): {Native.LastError()}");
            return;
        }
        _panel = PanelSwapChain.Of(Stage);
        ShowSwapChain();
    }

    private void ShowSwapChain()
    {
        if (_panel is null || _stage == IntPtr.Zero)
        {
            return;
        }
        var result = _panel.SetSwapChain(Native.oyna_drop_stage_swap_chain(_stage));
        if (result != 0)
        {
            Log.Write("drop", $"the panel refused the picture: 0x{result:X8}");
        }
    }

    internal unsafe void ShowPhoto(byte[] pixels, uint width, uint height)
    {
        if (_stage == IntPtr.Zero || pixels.Length < (long)width * height * 4)
        {
            return;
        }
        fixed (byte* bytes = pixels)
        {
            if (Native.oyna_drop_stage_photo(_stage, bytes, width, height) != Native.Ok)
            {
                Log.Write("drop", $"a photo was not shown: {Native.LastError()}");
            }
        }
        Wake();
    }

    internal void ShowPhoto(DropPicture picture) => ShowPhoto(picture.Pixels, picture.Width, picture.Height);

    /// <summary>One of <c>Native.DropAct…</c>.</summary>
    internal void Act(int act, float value = 0)
    {
        if (_stage != IntPtr.Zero)
        {
            _ = Native.oyna_drop_stage_act(_stage, act, value);
            Wake();
            return;
        }
        var (phase, cue) = act switch
        {
            Native.DropActNear => (DropPhase.Together, DropCues.Meet),
            Native.DropActSend => (DropPhase.Flying, DropCues.Send),
            Native.DropActOffered => (DropPhase.Flying, default),
            Native.DropActSaved => (DropPhase.Landed, DropCues.Saved),
            Native.DropActReceived => (Phase, default),
            _ => (DropPhase.Apart, default(DropCues)),
        };
        Phase = phase;
        ShowWords();
        if (cue != default)
        {
            Cue?.Invoke(cue);
        }
    }

    internal void PeerMoved(float through, float offset, float speed)
    {
        if (_stage != IntPtr.Zero)
        {
            _ = Native.oyna_drop_stage_moved(_stage, through, offset, speed);
            Wake();
        }
    }

    /// <summary>Something changed, so a still picture has to move again.</summary>
    private void Wake()
    {
        if (_moving || _closed || _stage == IntPtr.Zero)
        {
            return;
        }
        _moving = true;
        _lastFrame = _clock.Elapsed;
        CompositionTarget.Rendering += Render;
    }

    private void Rest()
    {
        if (_moving)
        {
            _moving = false;
            CompositionTarget.Rendering -= Render;
        }
    }

    private void Render(object? sender, object args)
    {
        var now = _clock.Elapsed;
        var seconds = (float)(now - _lastFrame).TotalSeconds;
        _lastFrame = now;
        if (Native.oyna_drop_stage_frame(_stage, seconds, out var frame) != Native.Ok)
        {
            // The graphics driver restarted; there is a new swap chain.
            Log.Write("drop", $"drawing again: {Native.LastError()}");
            ShowSwapChain();
        }
        if (frame.Still != 0)
        {
            Rest();
        }
        if (Phase != frame.Phase || _letGoSends != (frame.WouldSend != 0))
        {
            Phase = frame.Phase;
            _letGoSends = frame.WouldSend != 0;
            ShowWords();
        }
        if (frame.Moved != 0)
        {
            Moved?.Invoke(frame);
        }
        if (frame.Cues != default)
        {
            Cue?.Invoke(frame.Cues);
        }
    }

    private void Room_SizeChanged(object sender, SizeChangedEventArgs e)
    {
        ResizeStage();
        PlaceWords();
    }

    private void Words_SizeChanged(object sender, SizeChangedEventArgs e) => PlaceWords();

    private void Stage_CompositionScaleChanged(SwapChainPanel sender, object args) => ResizeStage();

    private void ResizeStage()
    {
        if (_stage == IntPtr.Zero || Room.ActualWidth <= 0 || Room.ActualHeight <= 0)
        {
            return;
        }
        if (Native.oyna_drop_stage_resize(
                _stage, (float)Room.ActualWidth, (float)Room.ActualHeight, Stage.CompositionScaleX, (float)_unit) != Native.Ok)
        {
            Log.Write("drop", $"the picture kept its size: {Native.LastError()}");
        }
        Wake();
    }

    // MARK: The hand

    private void Touch(int action, PointerRoutedEventArgs e)
    {
        if (_stage == IntPtr.Zero)
        {
            return;
        }
        var at = e.GetCurrentPoint(Room).Position;
        var took = Native.oyna_drop_stage_touch(
            _stage, action, (float)at.X, (float)at.Y, (float)_clock.Elapsed.TotalSeconds);
        if (took != 0)
        {
            _ = Room.CapturePointer(e.Pointer);
        }
        Wake();
    }

    private void Room_PointerPressed(object sender, PointerRoutedEventArgs e)
    {
        if (e.GetCurrentPoint(Room).Properties.PointerUpdateKind is PointerUpdateKind.RightButtonPressed
            or PointerUpdateKind.MiddleButtonPressed)
        {
            return;
        }
        Touch(Native.DropTouchDown, e);
    }

    private void Room_PointerMoved(object sender, PointerRoutedEventArgs e)
    {
        if (Phase == DropPhase.Held || e.Pointer.IsInContact)
        {
            Touch(Native.DropTouchMove, e);
        }
    }

    private void Room_PointerReleased(object sender, PointerRoutedEventArgs e) => Touch(Native.DropTouchUp, e);

    // Also after a release, when nothing is held any more.
    private void Room_PointerCaptureLost(object sender, PointerRoutedEventArgs e) => Touch(Native.DropTouchCancel, e);

    // MARK: The words

    private void Change<T>(ref T field, T value)
    {
        if (!EqualityComparer<T>.Default.Equals(field, value))
        {
            field = value;
            ShowWords();
        }
    }

    private void ShowWords()
    {
        TitleText.Text = _letGoSends && Phase == DropPhase.Held ? Strings.Get("drop.let_go") : _title;
        DetailText.Text = _detail;
        DetailText.Visibility = _detail.Length > 0 ? Visibility.Visible : Visibility.Collapsed;
        WordsBox.Visibility = _title.Length > 0 ? Visibility.Visible : Visibility.Collapsed;
        ShareBar.Value = _share;
        ShareBar.Visibility = _share is > 0 and < 1 && !_isOver ? Visibility.Visible : Visibility.Collapsed;

        AcceptButton.Visibility = DeclineButton.Visibility = _asks ? Visibility.Visible : Visibility.Collapsed;

        var sends = _side == DropSide.Sender;
        var chooses = sends && !_isOver && Phase is not (DropPhase.Flying or DropPhase.Landed);
        // No name yet: the nearest device is still looked for.
        SendButton.Visibility = chooses && _peer.Length > 0 ? Visibility.Visible : Visibility.Collapsed;
        var canSend = Phase != DropPhase.Apart;
        if (canSend && !SendButton.IsEnabled)
        {
            // Enter sends, unless the person is already somewhere else.
            SendButton.IsEnabled = true;
            _ = SendButton.Focus(FocusState.Programmatic);
        }
        SendButton.IsEnabled = canSend;
        SendButton.Content = Strings.Format("drop.send_to", _peer);
        ChooseButton.Visibility = chooses && Devices().Count > (_peer.Length > 0 ? 1 : 0)
            ? Visibility.Visible
            : Visibility.Collapsed;
        ChooseButton.Content = _peer.Length > 0 ? null : Strings.Get("drop.choose_device");
        AutomationProperties.SetName(ChooseButton, Strings.Get(_peer.Length > 0 ? "drop.another" : "drop.choose_device"));
        LeaveButton.Visibility = sends ? Visibility.Visible : Visibility.Collapsed;
        LeaveButton.Content = Strings.Get(_isOver || Phase == DropPhase.Landed ? "drop.done" : "common.cancel");
        PlaceWords();
    }

    /// <summary>Under the photo, wherever it is on this side.</summary>
    private void PlaceWords()
    {
        var (width, height) = (Room.ActualWidth, Room.ActualHeight);
        if (height <= 0)
        {
            return;
        }
        var unit = Math.Min(Math.Min(_unit, width), height * 0.6);
        var top = _side == DropSide.Sender
            ? unit * 1.42
            : Phase == DropPhase.Landed || _asks
                ? (height * 0.53) + (unit * 0.5) + 24
                : height * 0.12;
        top = Math.Max(0, Math.Min(top, height - Words.ActualHeight - 16));
        Words.Margin = new Thickness(20, top, 20, 0);
    }

    private void ChooseMenu_Opening(object? sender, object e)
    {
        ChooseMenu.Items.Clear();
        foreach (var device in Devices())
        {
            var item = new MenuFlyoutItem { Text = device.Name };
            item.Click += (_, _) => Chosen?.Invoke(device);
            ChooseMenu.Items.Add(item);
        }
    }

    private void Accept_Click(object sender, RoutedEventArgs e) => Answered?.Invoke(true);

    private void Decline_Click(object sender, RoutedEventArgs e) => Answered?.Invoke(false);

    private void Send_Click(object sender, RoutedEventArgs e) => Act(Native.DropActSend);

    private void Leave_Click(object sender, RoutedEventArgs e) => Left?.Invoke();

    private void Escape_Invoked(KeyboardAccelerator sender, KeyboardAcceleratorInvokedEventArgs args)
    {
        args.Handled = true;
        Left?.Invoke();
    }
}
