using System.Collections.ObjectModel;
using System.Diagnostics;
using System.Numerics;
using System.Reflection;
using System.Runtime.CompilerServices;
using System.Runtime.InteropServices;
using System.Text;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Controls.Primitives;
using Microsoft.UI.Xaml.Hosting;
using Microsoft.UI.Xaml.Input;
using Windows.ApplicationModel.DataTransfer;
using Windows.Storage.Pickers;
using Windows.UI.ViewManagement;

namespace Oyna.WinUI;

/// <summary>
/// Devices, This PC and Settings (native-experience.md §4). Sessions
/// open in their own <see cref="SessionWindow"/>; adding a device opens a
/// <see cref="PairingSheet"/> (MainWindow.Sheets.cs).
/// </summary>
public sealed partial class MainWindow : Window
{
    /// A device missing from this many scans in a row leaves Nearby. One
    /// missed mDNS answer should not make a card blink.
    private const int MissedScansBeforeGone = 2;
    private const ulong NinetyDaysSeconds = 90UL * 24 * 60 * 60;

    private readonly ObservableCollection<DeviceCard> _yours = [];
    private readonly ObservableCollection<DeviceCard> _saved = [];
    private readonly ObservableCollection<DeviceCard> _nearby = [];
    private readonly ObservableCollection<TrustedDeviceItem> _myDevices = [];
    private readonly ObservableCollection<TrustedDeviceItem> _savedDevices = [];
    private readonly Dictionary<string, Found> _found = new(StringComparer.Ordinal);
    private readonly Dictionary<string, int> _missedScans = new(StringComparer.Ordinal);
    private readonly HashSet<string> _seenThisScan = new(StringComparer.Ordinal);
    /// <summary>Other addresses heard this scan, kept in case the known one stays silent.</summary>
    private readonly Dictionary<string, Found> _otherAddresses = new(StringComparer.Ordinal);
    /// <summary>A card's menu is open; changing the cards now would close it.</summary>
    private bool _cardMenuOpen;
    private readonly DeviceMemory _memory;
    private readonly DispatcherTimer _scanTimer;
    private readonly DispatcherTimer _hostTimer;
    private GCHandle _self;
    private IntPtr _discovery;
    private IntPtr _host;
    private bool _scanning;
    private bool _quitting;
    private bool _shareBusy;
    private uint _lastFilesPending;
    private int _lastHostState = -1;
    private int _lastTrustedCount = -1;
    // Viewer count at the last device-list refresh, so "Connected now" follows people coming and going.
    private long _lastViewerCount = -1;
    private bool _hostPairingOpen;
    private bool _updatingTrustedLists;
    private bool _updatingSettingsCombos;
    private List<string> _staleMyDeviceKeys = [];
    private string? _activeBannerId;
    private readonly HashSet<string> _animatedCards = new(StringComparer.Ordinal);
    /// Pads refused as of the last status read, so the driver prompt fires once
    /// per refusal rather than on every tick (Phase 3 plan 04 M4).
    private uint _lastPadsRefused;
    private string? _driverNote;
    /// Whether the driver prompt has been shown this run. One ask, not a nag.
    private bool _driverPromptShown;
    /// Prevents repeated UAC firewall prompts when toggling Share on in one run.
    private bool _firewallAutoPrompted;
    private bool _firewallFixing;
    /// The persistent "Match this screen" setting (Phase 3 plan 11 M2). The
    /// same file the Rust host reads, so the setting and the first-time
    /// confirmation cannot disagree.
    private readonly MatchScreenSettings _matchScreen = MatchScreenSettings.Load(App.DataDirectory);
    /// Keeps a programmatic `IsOn` from looking like a person's click.
    private bool _matchScreenUpdating;
    /// The same, for the per-session override in the sharing panel.
    private bool _matchSessionUpdating;

    public MainWindow()
    {
        _memory = DeviceMemory.Load(App.DataDirectory);
        InitializeComponent();
        SessionHistoryButton.Content = Strings.Get("history.open");
        Title = string.IsNullOrWhiteSpace(App.InstanceId) ? "Oyna" : $"Oyna ({App.DeviceName})";
        WindowIcon.Apply(AppWindow);
        ExtendsContentIntoTitleBar = true;
        SetTitleBar(AppTitleBar);
        AppTitleText.Text = Title;
        WindowLayout.SetInitialSize(this, 960, 680);
        SwipeCard.AllClosed += () => DispatcherQueue.TryEnqueue(Rebuild);
        YoursGrid.ItemsSource = _yours;
        SavedGrid.ItemsSource = _saved;
        NearbyGrid.ItemsSource = _nearby;
        MyDevicesList.ItemsSource = _myDevices;
        SavedDevicesList.ItemsSource = _savedDevices;

        DeviceNameBox.Text = App.BaseDeviceName;
        VersionText.Text = $"Oyna {AppVersion()}";
        DetailsToggle.IsOn = _memory.ShowDetails;
        ShareAtSignInToggle.IsOn = _memory.ShareAtSignIn;
        ShareAtSignInToggle.IsEnabled = string.IsNullOrWhiteSpace(App.InstanceId);
        SyncSettingsCombos();
        ApplyLocalizedCopy();

        _matchScreenUpdating = true;
        MatchScreenToggle.IsOn = _matchScreen.IsOn;
        _matchScreenUpdating = false;
        UpdateMatchScreenText();
        UpdateMatchSession();
        Nav.SelectedItem = DevicesNav;
        ShowPlace(DevicesNav);
        Rebuild();
        RefreshTrustedDevices();
        UpdateHomeBanners();

        _self = GCHandle.Alloc(this);
        RegisterHostPrompts();
        // Lists update by themselves (§3: no Refresh). Scans run only while
        // the window is on screen.
        _scanTimer = new DispatcherTimer { Interval = TimeSpan.FromSeconds(8) };
        _scanTimer.Tick += (_, _) => _ = ScanAsync();
        _hostTimer = new DispatcherTimer { Interval = TimeSpan.FromSeconds(1) };
        _hostTimer.Tick += (_, _) => RefreshShareStatus();
        AppWindow.Closing += OnClosing;
        Closed += OnClosed;
        RootGrid.Loaded += (_, _) =>
        {
            _rootLoaded.TrySetResult();
            StartMarks();
            _dropTimer.Tick += (_, _) => PumpDrop();
            StartDrop();
            StartWatching();
        };

        TrayIcon.Install(
            ShowFromTray,
            Quit,
            OpenSettingsFromTray,
            ToggleSharing,
            WatchingText,
            ToggleHostPause,
            IsHostPaused,
            () => _yours.Select(card => card.Name).ToList(),
            OpenFromTray);
        BindBannerVisibility(StaleMyDevicesBanner, PermissionBanner, ShareFirewallBanner, HintOrWhatsNewBanner, DevicesInfo);
        try
        {
            Windows.Networking.Connectivity.NetworkInformation.NetworkStatusChanged += OnNetworkStatusChanged;
        }
        catch (Exception ex)
        {
            Log.Write("app", $"could not subscribe to NetworkStatusChanged: {ex.Message}");
        }
        Log.Write("app", "main window created");
    }

    private static void BindBannerVisibility(params InfoBar[] bars)
    {
        foreach (var bar in bars)
        {
            bar.Visibility = bar.IsOpen ? Visibility.Visible : Visibility.Collapsed;
            bar.RegisterPropertyChangedCallback(InfoBar.IsOpenProperty, (sender, _) =>
            {
                if (sender is InfoBar infoBar)
                {
                    infoBar.Visibility = infoBar.IsOpen ? Visibility.Visible : Visibility.Collapsed;
                }
            });
        }
    }

    internal void ApplyOnboardingResult(bool startDiscovery)
    {
        App.RefreshDeviceName();
        Title = string.IsNullOrWhiteSpace(App.InstanceId) ? "Oyna" : $"Oyna ({App.DeviceName})";
        DeviceNameBox.Text = App.BaseDeviceName;
        SyncSettingsCombos();
        ApplyLocalizedCopy();
        UpdateHomeBanners();

        if (startDiscovery)
        {
            Nav.SelectedItem = DevicesNav;
            ShowPlace(DevicesNav);
            StartWatching();
        }
    }

    private void SyncSettingsCombos()
    {
        _updatingSettingsCombos = true;
        try
        {
            var lang = Strings.Language;
            foreach (var item in SettingsLanguageCombo.Items.OfType<ComboBoxItem>())
            {
                if (string.Equals(item.Tag as string, lang, StringComparison.Ordinal))
                {
                    SettingsLanguageCombo.SelectedItem = item;
                    break;
                }
            }
        }
        finally
        {
            _updatingSettingsCombos = false;
        }
    }

    private void ApplyLocalizedCopy()
    {
        // Every local:Loc key in the XAML, in the language just chosen.
        Loc.Refresh();
        MyDevicesSectionHeader.Text = Strings.Get("devices.my_devices");
        SavedSectionHeader.Text = Strings.Get("devices.saved");
        NearbySectionHeader.Text = Strings.Get("devices.nearby");
        MyDevicesListHeader.Text = Strings.Get("devices.my_devices");
        SavedDevicesListHeader.Text = Strings.Get("devices.saved");
        StaleKeepButton.Content = Strings.Get("devices.keep");
        StaleRemoveButton.Content = Strings.Get("devices.remove");
        AddDeviceText.Text = Strings.Get("add.title");
        AutomationProperties.SetName(AddDeviceButton, Strings.Get("add.title"));
        EmptyAddButton.Content = Strings.Get("add.title");
        SettingsGeneralHeader.Text = Strings.Get("settings.general");
        SettingsSessionHeader.Text = Strings.Get("settings.in_session");
        SettingsStartupHeader.Text = Strings.Get("settings.startup");
        StartupText.Text = Strings.Get("settings.startup_body");
        SettingsPrivacyHeader.Text = Strings.Get("settings.privacy");
        StoredDataButton.Content = Strings.Get("stored.title");
        ForgetEverythingButton.Content = Strings.Get("stored.forget_button");

        DeviceNameLabel.Text = Strings.Get("settings.device_name");
        DeviceNameHintText.Text = Strings.Get("settings.device_name_hint");
        SaveDeviceNameButton.Content = Strings.Get("settings.save");
        SettingsLanguageCombo.Header = Strings.Get("settings.language");
        GetToKnowButton.Content = Strings.Get("settings.get_to_know");
        ShowTourAgainButton.Content = Strings.Get("settings.show_tour");

        GetToKnowTitleText.Text = Strings.Get("know.title");
        KnowConnectionsTitleText.Text = Strings.Get("know.connections_title");
        KnowConnectionsBodyText.Text = Strings.Get("know.connections_body");
        KnowDropTitleText.Text = Strings.Get("know.drop_title");
        KnowDropBodyText.Text = Strings.Get("know.drop_body");
        KnowClipboardTitleText.Text = Strings.Get("know.clipboard_title");
        KnowClipboardBodyText.Text = Strings.Get("know.clipboard_body");
        KnowPrivacyTitleText.Text = Strings.Get("know.privacy_title");
        KnowPrivacyBodyText.Text = Strings.Get("know.privacy_body");
    }

    private void UpdateHomeBanners()
    {
        var (networkOk, detail) = OnboardingWindow.CheckNetworkPermission();
        ApplyFirewallBannerState(networkOk, detail);

        // Show at most one What's New or first-use hint card per launch (Task 28 §4.3).
        var script = OnboardingScript.Load(log: msg => Log.Write("onboarding", msg));
        var currentVersion = AppVersion();
        var whatsNew = script.WhatsNew.FirstOrDefault(entry =>
            !string.IsNullOrWhiteSpace(entry.Id) &&
            !string.Equals(App.Onboarding.LastWhatsNewShown, entry.Id, StringComparison.Ordinal));
        if (App.Onboarding.OnboardingVersionDone > 0 &&
            whatsNew is not null &&
            !string.Equals(whatsNew.MinVersion, "x.y.0", StringComparison.Ordinal))
        {
            _activeBannerId = $"whatsnew:{whatsNew.Id}";
            HintOrWhatsNewBanner.Title = Strings.Get($"whatsnew.{whatsNew.Id}.title");
            HintOrWhatsNewBanner.Message = Strings.Get($"whatsnew.{whatsNew.Id}.body");
            HintOrWhatsNewBanner.IsOpen = true;
            _ = currentVersion;
            return;
        }

        if (!App.Onboarding.HintsSeen.Contains("connections"))
        {
            _activeBannerId = "hint:connections";
            HintOrWhatsNewBanner.Title = string.Empty;
            HintOrWhatsNewBanner.Message = Strings.Get("hint.connections");
            HintOrWhatsNewBanner.IsOpen = true;
        }
        else
        {
            _activeBannerId = null;
            HintOrWhatsNewBanner.IsOpen = false;
        }
    }

    private void HintOrWhatsNewBanner_Closed(InfoBar sender, object args)
    {
        if (string.IsNullOrEmpty(_activeBannerId))
        {
            return;
        }
        if (_activeBannerId.StartsWith("hint:", StringComparison.Ordinal))
        {
            var hintId = _activeBannerId["hint:".Length..];
            App.Onboarding.MarkHintSeen(hintId);
        }
        else if (_activeBannerId.StartsWith("whatsnew:", StringComparison.Ordinal))
        {
            var entryId = _activeBannerId["whatsnew:".Length..];
            App.Onboarding.LastWhatsNewShown = entryId;
            App.Onboarding.Save();
        }
        _activeBannerId = null;
    }

    private void ApplyFirewallBannerState(bool networkOk, string detail)
    {
        if (!networkOk)
        {
            PermissionBanner.Message = detail;
            PermissionBanner.IsOpen = true;
            ShareFirewallBanner.Message = detail;
            ShareFirewallBanner.IsOpen = _host != IntPtr.Zero || ShareToggle.IsOn;
        }
        else
        {
            PermissionBanner.IsOpen = false;
            ShareFirewallBanner.IsOpen = false;
        }
    }

    private void OnNetworkStatusChanged(object? sender)
    {
        _ = DispatcherQueue.TryEnqueue(async () =>
        {
            if (_quitting)
            {
                return;
            }
            var (ok, detail) = await Task.Run(OnboardingWindow.CheckNetworkPermission);
            if (!_quitting)
            {
                ApplyFirewallBannerState(ok, detail);
            }
        });
    }

    private async Task EnsureFirewallForSharingAsync(bool autoPrompt)
    {
        var (ok, detail) = await Task.Run(OnboardingWindow.CheckNetworkPermission);
        if (ok)
        {
            ApplyFirewallBannerState(true, detail);
            return;
        }

        if (autoPrompt && !_firewallAutoPrompted && !_firewallFixing)
        {
            _firewallAutoPrompted = true;
            await FixFirewallInAppAsync();
            return;
        }

        ApplyFirewallBannerState(false, detail);
    }

    private async Task FixFirewallInAppAsync()
    {
        if (_firewallFixing)
        {
            return;
        }
        _firewallFixing = true;
        PermissionBannerButton.IsEnabled = false;
        ShareFirewallAllowButton.IsEnabled = false;
        try
        {
            await WindowsFirewall.AllowCurrentExeAsync();
            var (ok, detail) = await Task.Run(OnboardingWindow.CheckNetworkPermission);
            ApplyFirewallBannerState(ok, detail);
        }
        finally
        {
            PermissionBannerButton.IsEnabled = true;
            ShareFirewallAllowButton.IsEnabled = true;
            _firewallFixing = false;
        }
    }

    private async void OpenNetworkSettings_Click(object sender, RoutedEventArgs e)
    {
        await FixFirewallInAppAsync();
    }

    private void ToggleHostPause()
    {
        if (_host == IntPtr.Zero)
        {
            return;
        }
        var isPaused = IsHostPaused();
        Native.oyna_host_set_paused(_host, isPaused ? 0 : 1);
        Log.Write("host", isPaused ? "sharing resumed from tray" : "sharing paused from tray");
    }

    private bool IsHostPaused()
    {
        return _host != IntPtr.Zero && Native.oyna_host_is_paused(_host, out var p) == 0 && p != 0;
    }

    private void HostRow_PointerEntered(object sender, PointerRoutedEventArgs e)
    {
        if (sender is SelectorItem row)
        {
            AnimateCardScale(row, 1.018f);
            // A finger that lands on a card may be about to swipe it.
            if (row.Content is DeviceCard host && e.Pointer.PointerDeviceType != Microsoft.UI.Input.PointerDeviceType.Touch)
            {
                TryPreconnect(host);
            }
        }
    }

    private void HostRow_PointerExited(object sender, PointerRoutedEventArgs e)
    {
        if (sender is SelectorItem row)
        {
            AnimateCardScale(row, 1.0f);
        }
        if (sender is SelectorItem { Content: DeviceCard card }) CancelPreconnect(card);
    }

    private void HostRow_PointerPressed(object sender, PointerRoutedEventArgs e)
    {
        if (sender is SelectorItem row)
        {
            AnimateCardScale(row, 0.97f);
        }
    }

    private void HostRow_PointerReleased(object sender, PointerRoutedEventArgs e)
    {
        if (sender is SelectorItem row)
        {
            AnimateCardScale(row, 1.018f);
        }
    }

    private void HostRow_GotFocus(object sender, RoutedEventArgs e)
    {
        // Only when a person moves to it with the keyboard. Focus also lands here
        // by itself when a window or dialog closes, and warming up then shows
        // "is watching" on the other device for no reason.
        if (sender is SelectorItem { FocusState: FocusState.Keyboard } row && row.Content is DeviceCard host)
        {
            TryPreconnect(host);
        }
    }

    private void HostRow_LostFocus(object sender, RoutedEventArgs e)
    {
        if (sender is SelectorItem { Content: DeviceCard card }) CancelPreconnect(card);
    }

    /// <summary>
    /// Emil Design Engineering Snap spring for tactile card hover/press micro-interactions.
    /// Composite-only Scale animation; falls back cleanly when animations are disabled.
    /// </summary>
    private static void AnimateCardScale(UIElement container, float targetScale)
    {
        if (!new UISettings().AnimationsEnabled)
        {
            return;
        }
        var size = container.ActualSize;
        if (size.X <= 0 || size.Y <= 0)
        {
            return;
        }
        var visual = ElementCompositionPreview.GetElementVisual(container);
        visual.CenterPoint = new Vector3(size.X / 2f, size.Y / 2f, 0f);
        var spring = visual.Compositor.CreateSpringVector3Animation();
        spring.FinalValue = new Vector3(targetScale, targetScale, 1f);
        spring.DampingRatio = 0.85f;
        spring.Period = TimeSpan.FromMilliseconds(35);
        visual.StartAnimation("Scale", spring);
    }

    private (byte Codec, byte Mask) SelectedCodec() => CodecBox.SelectedIndex switch
    {
        1 => (Native.CodecH264, (byte)0),
        2 => (Native.CodecHevc, (byte)0),
        3 => (Native.CodecAv1, (byte)0),
        _ => ((byte)0, Native.CodecMaskAll),
    };

    // Pointer exit and keyboard focus loss can arrive after the click
    // activates its session window. Only the owning card can cancel.
    private (string Host, ushort Port)? _hoverTarget;

    private void TryPreconnect(DeviceCard host)
    {
        if (!host.IsKnown || !host.IsNearby || host.Kind != Native.DeviceKindPersonal ||
            host.NeedsUpdate || host.IsFilesOnly || host.IsLoginScreen ||
            string.IsNullOrWhiteSpace(host.Host) || _openSessions.ContainsKey($"{host.Host}:{host.Port}"))
        {
            return;
        }
        var (codec, mask) = SelectedCodec();
        var options = new SessionOptions { Host = host.Host, Port = host.Port, Codec = codec, CodecMask = mask };
        var address = NativeStrings.Utf8(options.Host);
        try
        {
            var request = options.ToRequest(address, IntPtr.Zero);
            if (Native.oyna_session_pre_connect(in request, App.Identity) == 1)
                _hoverTarget = (host.Host, host.Port);
        }
        finally
        {
            Marshal.FreeHGlobal(address);
        }
    }

    private void CancelPreconnect(DeviceCard? card = null)
    {
        if (_hoverTarget is not { } target) return;
        if (card != null && target != (card.Host, card.Port)) return;
        _hoverTarget = null;
        Native.oyna_session_cancel_pre_connect();
    }

    internal void ShowFromTray()
    {
        AppWindow.Show();
        Activate();
        StartWatching();
    }

    private void OpenSettingsFromTray()
    {
        ShowFromTray();
        Nav.SelectedItem = SettingsNav;
    }

    /// The tray's share switch, and its Stop while someone watches.
    private void ToggleSharing()
    {
        if (!_shareBusy)
        {
            ShareToggle.IsOn = !ShareToggle.IsOn;
        }
    }

    /// <summary>"Anna's iPhone is watching", or null when nobody is.</summary>
    private string? WatchingText()
    {
        if (_host == IntPtr.Zero || Native.oyna_host_status(_host, out var status) != 0 || status.Viewers == 0)
        {
            return null;
        }
        var name = ReadViewerName();
        return status.Viewers switch
        {
            1 when name.Length > 0 => Strings.Format("banner.viewer_named", name),
            1 => Strings.Get("banner.viewer_one"),
            _ => Strings.Format("banner.viewers_many", status.Viewers),
        };
    }

    /// <summary>A device picked in the tray menu: show the window and open it.</summary>
    private void OpenFromTray(string name)
    {
        ShowFromTray();
        if (FindCard(name) is { } card)
        {
            OpenOrAdd(card);
        }
    }

    /// <summary>
    /// Resumes sharing after sign-in. The autostart Run entry starts Oyna
    /// hidden, then this takes the normal toggle path so the status text,
    /// error handling and autostart bookkeeping stay in one place.
    /// </summary>
    internal void StartSharingOnLaunch()
    {
        if (_host != IntPtr.Zero || _shareBusy)
        {
            return;
        }
        _shareBusy = true;
        try
        {
            ShareToggle.IsOn = true;
        }
        finally
        {
            _shareBusy = false;
        }
        if (_host == IntPtr.Zero)
        {
            _ = StartSharingAsync(fromUserToggle: false);
        }
    }

    // ------------------------------------------------------------------
    // Places
    // ------------------------------------------------------------------

    private void Nav_SelectionChanged(NavigationView sender, NavigationViewSelectionChangedEventArgs args)
    {
        ShowPlace(args.SelectedItem as NavigationViewItem);
    }

    private void QuickShareStatus_Click(object sender, RoutedEventArgs e)
    {
        Nav.SelectedItem = ThisPcNav;
        ShowPlace(ThisPcNav);
    }

    private void UpdateSharingBeacon(string statusText, Windows.UI.Color dotColor, bool paused)
    {
        SharingPaneDot.Fill = new Microsoft.UI.Xaml.Media.SolidColorBrush(dotColor);
        SharingPaneBeacon.Visibility = Visibility.Visible;
        var tip = Strings.Format("main.beacon_tip", statusText);
        ToolTipService.SetToolTip(SharingPaneBeacon, tip);
        AutomationProperties.SetName(SharingPaneBeacon, tip);
        TrayIcon.SetSharing(true, paused);
    }

    private void HideSharingBeacon()
    {
        SharingPaneBeacon.Visibility = Visibility.Collapsed;
        TrayIcon.SetSharing(false);
    }

    private void CardMoreButton_Click(object sender, RoutedEventArgs e)
    {
        if (sender is Button button && button.Tag is string key)
        {
            BuildCardMenu(key).ShowAt(button);
        }
    }

    private void ShowPlace(NavigationViewItem? item)
    {
        SwipeCard.CloseOpen();
        var place = item ?? DevicesNav;
        UIElement target = DevicesPlace;
        if (place == ThisPcNav)
        {
            target = ThisPcPlace;
        }
        else if (place == SettingsNav)
        {
            target = SettingsPlace;
        }
        DevicesPlace.Visibility = place == DevicesNav ? Visibility.Visible : Visibility.Collapsed;
        ThisPcPlace.Visibility = place == ThisPcNav ? Visibility.Visible : Visibility.Collapsed;
        SettingsPlace.Visibility = place == SettingsNav ? Visibility.Visible : Visibility.Collapsed;
        GetToKnowPlace.Visibility = Visibility.Collapsed;
        AnimatePlaceEntrance(target);
    }

    private void GetToKnow_Click(object sender, RoutedEventArgs e)
    {
        DevicesPlace.Visibility = Visibility.Collapsed;
        ThisPcPlace.Visibility = Visibility.Collapsed;
        SettingsPlace.Visibility = Visibility.Collapsed;
        GetToKnowPlace.Visibility = Visibility.Visible;
        AnimatePlaceEntrance(GetToKnowPlace);
    }

    private void GetToKnowBack_Click(object sender, RoutedEventArgs e)
    {
        ShowPlace(SettingsNav);
    }

    /// <summary>
    /// Subtle spatial Glide entrance when switching top-level places.
    /// Animates GPU-composited Opacity + Offset only.
    /// </summary>
    private static void AnimatePlaceEntrance(UIElement target)
    {
        if (!new UISettings().AnimationsEnabled)
        {
            return;
        }
        var visual = ElementCompositionPreview.GetElementVisual(target);
        var compositor = visual.Compositor;

        var fade = compositor.CreateScalarKeyFrameAnimation();
        fade.InsertKeyFrame(0f, 0f);
        fade.InsertKeyFrame(1f, 1f);
        fade.Duration = TimeSpan.FromMilliseconds(180);

        var slide = compositor.CreateVector3KeyFrameAnimation();
        slide.InsertKeyFrame(0f, new Vector3(0f, 10f, 0f));
        slide.InsertKeyFrame(1f, Vector3.Zero);
        slide.Duration = TimeSpan.FromMilliseconds(180);

        visual.StartAnimation("Opacity", fade);
        visual.StartAnimation("Offset", slide);
    }

    // ------------------------------------------------------------------
    // Devices: discovery
    // ------------------------------------------------------------------

    private void StartWatching()
    {
        if (_quitting)
        {
            return;
        }
        if (!_scanTimer.IsEnabled)
        {
            _scanTimer.Start();
        }
        _ = ScanAsync();
    }

    private bool _lookingFailed;
    private DateTime? _emptySince;

    /// <summary>
    /// The spinner only spins while Oyna is really looking. When looking
    /// fails it stops, the line says so, and the help below it opens.
    /// </summary>
    private void SetLookingFailed(bool failed)
    {
        _lookingFailed = failed;
        LookingRing.IsActive = !failed;
        LookingRing.Visibility = failed ? Visibility.Collapsed : Visibility.Visible;
        LookingText.Text = Strings.Get(failed ? "main.cant_look" : "main.watching");
        UpdateEmptyHelp(EmptyPanel.Visibility == Visibility.Visible);
    }

    /// <summary>
    /// After 20 seconds with no device in sight, or as soon as looking
    /// fails, the empty page shows what usually fixes it.
    /// </summary>
    private void UpdateEmptyHelp(bool empty)
    {
        if (!empty)
        {
            _emptySince = null;
            EmptyHelpPanel.Visibility = Visibility.Collapsed;
            return;
        }
        _emptySince ??= DateTime.UtcNow;
        var waitedLongEnough = DateTime.UtcNow - _emptySince.Value >= TimeSpan.FromSeconds(20);
        EmptyHelpPanel.Visibility = _lookingFailed || waitedLongEnough ? Visibility.Visible : Visibility.Collapsed;
    }

    private async void EmptyFirewallButton_Click(object sender, RoutedEventArgs e)
    {
        EmptyFirewallButton.IsEnabled = false;
        try
        {
            await FixFirewallInAppAsync();
        }
        catch (Exception error)
        {
            Log.Write("firewall", error.ToString());
        }
        finally
        {
            EmptyFirewallButton.IsEnabled = true;
        }
        _ = ScanAsync();
    }

    private void StopWatching()
    {
        _scanTimer.Stop();
    }

    private async Task ScanAsync()
    {
        if (_scanning || _quitting)
        {
            return;
        }
        _scanning = true;
        try
        {
            var previous = _discovery;
            _discovery = IntPtr.Zero;
            if (previous != IntPtr.Zero)
            {
                await Task.Run(() => Native.oyna_discovery_stop(previous));
            }

            _seenThisScan.Clear();
            _otherAddresses.Clear();
            var handle = StartDiscovery(out var error);
            if (handle == IntPtr.Zero)
            {
                SetLookingFailed(true);
                Log.Write("discovery", $"start failed ({error}): {Native.LastError()}");
                return;
            }
            _discovery = handle;
            await Task.Delay(TimeSpan.FromSeconds(4));

            foreach (var name in _found.Keys.ToList())
            {
                if (_seenThisScan.Contains(name))
                {
                    _missedScans.Remove(name);
                    continue;
                }
                if (_otherAddresses.TryGetValue(name, out var moved))
                {
                    TakeAddress(name, moved);
                    continue;
                }
                var missed = _missedScans.GetValueOrDefault(name) + 1;
                if (missed >= MissedScansBeforeGone)
                {
                    _found.Remove(name);
                    _missedScans.Remove(name);
                }
                else
                {
                    _missedScans[name] = missed;
                }
            }
            SetLookingFailed(false);
            Rebuild();
        }
        catch (Exception error)
        {
            SetLookingFailed(true);
            Log.Write("discovery", error.ToString());
        }
        finally
        {
            _scanning = false;
        }
    }

    private unsafe IntPtr StartDiscovery(out int error)
    {
        var callback = (IntPtr)(delegate* unmanaged[Cdecl]<void*, HostRecord*, void>)&OnDiscovered;
        return Native.oyna_discovery_start(
            callback,
            (void*)GCHandle.ToIntPtr(_self),
            out error);
    }

    [UnmanagedCallersOnly(CallConvs = [typeof(CallConvCdecl)])]
    private static unsafe void OnDiscovered(void* userData, HostRecord* record)
    {
        if (userData is null || record is null)
        {
            return;
        }
        if (GCHandle.FromIntPtr((IntPtr)userData).Target is not MainWindow window)
        {
            return;
        }
        var name = NativeStrings.FromUtf8(record->Name);
        var host = NativeStrings.FromUtf8(record->Host);
        var role = NativeStrings.FromUtf8(record->Role);
        var security = NativeStrings.FromUtf8(record->Security);
        var port = record->Port;
        var paired = record->Reserved[0] != 0;
        window.DispatcherQueue.TryEnqueue(() => window.AddFound(name, host, port, role, security, paired));
    }

    private void AddFound(string name, string host, ushort port, string role, string security, bool paired)
    {
        if (string.IsNullOrWhiteSpace(host))
        {
            return;
        }
        var key = string.IsNullOrWhiteSpace(name) ? host : name.Trim();
        var heard = new Found(host, port, role, security, paired);
        if (_found.TryGetValue(key, out var known))
        {
            // One device often answers on several addresses (IPv6, a virtual
            // adapter for WSL or Hyper-V). Following each one in turn would
            // replace its card several times a second.
            switch (AddressPolicy.Decide(known.Host, _seenThisScan.Contains(key), host))
            {
                case AddressPolicy.Answer.Keep:
                    if (paired && !known.Paired)
                    {
                        _found[key] = known with { Paired = true };
                        Rebuild();
                    }
                    return;
                case AddressPolicy.Answer.Wait:
                    _otherAddresses.TryAdd(key, heard);
                    return;
                default:
                    if (_seenThisScan.Contains(key))
                    {
                        heard = heard with { Paired = paired || known.Paired };
                    }
                    break;
            }
        }
        TakeAddress(key, heard);
        Rebuild();
    }

    private void TakeAddress(string key, Found device)
    {
        _seenThisScan.Add(key);
        _missedScans.Remove(key);
        _found[key] = device;
        if (device.Paired && key != device.Host && !DeviceMemory.IsTemporaryNeutralName(key))
        {
            _memory.ReplaceNeutralEndpoint(key, device.Host, device.Port);
        }
        else
        {
            _memory.UpdateAddress(key, device.Host, device.Port);
        }
    }

    /// <summary>Recomputes My Devices, Saved, and Nearby card lists.</summary>
    private void Rebuild()
    {
        if (_cardMenuOpen || SwipeCard.IsAnyOpen)
        {
            // It runs again when the menu or the swiped card closes.
            return;
        }
        var details = _memory.ShowDetails;
        var trustedItems = ReadTrustedDevices();
        var trustedByCanonical = new Dictionary<string, TrustedDeviceItem>(StringComparer.OrdinalIgnoreCase);
        foreach (var item in trustedItems)
        {
            trustedByCanonical.TryAdd(item.CanonicalName, item);
        }

        var yours = new List<DeviceCard>();
        var saved = new List<DeviceCard>();
        var matchedKeys = new HashSet<string>(StringComparer.Ordinal);
        var addedCanonicals = new HashSet<string>(StringComparer.OrdinalIgnoreCase);

        foreach (var device in _memory.Devices)
        {
            trustedByCanonical.TryGetValue(device.Name, out var meta);
            var displayName = meta?.DisplayName ?? device.Name;
            var keyHex = meta?.PublicKeyHex ?? string.Empty;
            var kind = meta?.Kind;
            var targetList = kind == Native.DeviceKindSaved ? saved : yours;
            addedCanonicals.Add(device.Name);

            if (_found.TryGetValue(device.Name, out var found))
            {
                matchedKeys.Add(device.Name);
                targetList.Add(new DeviceCard
                {
                    Name = displayName,
                    CanonicalName = device.Name,
                    PublicKeyHex = keyHex,
                    Kind = kind,
                    Host = found.Host,
                    Port = found.Port,
                    Role = found.Role,
                    Security = found.Security,
                    IsKnown = true,
                    Paired = found.Paired,
                    IsNearby = true,
                    ShowDetails = details,
                    LastUsedUnix = device.LastUsedUnix,
                });
            }
            else
            {
                var endpointMatch = _found.FirstOrDefault(pair =>
                    !_memory.Contains(pair.Key) &&
                    !matchedKeys.Contains(pair.Key) &&
                    string.Equals(pair.Value.Host, device.Host, StringComparison.OrdinalIgnoreCase) &&
                    (pair.Value.Port == device.Port || !string.IsNullOrEmpty(pair.Value.Host)));
                if (!string.IsNullOrEmpty(endpointMatch.Key))
                {
                    matchedKeys.Add(endpointMatch.Key);
                    targetList.Add(new DeviceCard
                    {
                        Name = displayName,
                        CanonicalName = device.Name,
                        PublicKeyHex = keyHex,
                        Kind = kind,
                        Host = endpointMatch.Value.Host,
                        Port = endpointMatch.Value.Port,
                        Role = endpointMatch.Value.Role,
                        Security = endpointMatch.Value.Security,
                        IsKnown = true,
                        Paired = endpointMatch.Value.Paired,
                        IsNearby = true,
                        ShowDetails = details,
                        LastUsedUnix = device.LastUsedUnix,
                    });
                }
                else
                {
                    targetList.Add(new DeviceCard
                    {
                        Name = displayName,
                        CanonicalName = device.Name,
                        PublicKeyHex = keyHex,
                        Kind = kind,
                        Host = device.Host,
                        Port = device.Port,
                        IsKnown = true,
                        Paired = !string.IsNullOrEmpty(keyHex),
                        IsNearby = false,
                        ShowDetails = details,
                        LastUsedUnix = device.LastUsedUnix,
                    });
                }
            }
        }

        // Include paired devices in the native trust store even if not yet in DeviceMemory (e.g. introduced My Devices).
        foreach (var meta in trustedItems)
        {
            if (addedCanonicals.Contains(meta.CanonicalName))
            {
                continue;
            }
            if (_found.TryGetValue(meta.CanonicalName, out var found))
            {
                matchedKeys.Add(meta.CanonicalName);
                var targetList = meta.Kind == Native.DeviceKindSaved ? saved : yours;
                targetList.Add(new DeviceCard
                {
                    Name = meta.DisplayName,
                    CanonicalName = meta.CanonicalName,
                    PublicKeyHex = meta.PublicKeyHex,
                    Kind = meta.Kind,
                    Host = found.Host,
                    Port = found.Port,
                    Role = found.Role,
                    Security = found.Security,
                    IsKnown = true,
                    Paired = true,
                    IsNearby = true,
                    ShowDetails = details,
                });
            }
            else
            {
                var targetList = meta.Kind == Native.DeviceKindSaved ? saved : yours;
                targetList.Add(new DeviceCard
                {
                    Name = meta.DisplayName,
                    CanonicalName = meta.CanonicalName,
                    PublicKeyHex = meta.PublicKeyHex,
                    Kind = meta.Kind,
                    Host = string.Empty,
                    Port = Native.DefaultPort,
                    IsKnown = true,
                    Paired = true,
                    IsNearby = false,
                    ShowDetails = details,
                });
            }
        }

        var nearby = new List<DeviceCard>();
        foreach (var pair in _found)
        {
            if (matchedKeys.Contains(pair.Key))
            {
                continue;
            }
            if (pair.Key.StartsWith("Oyna (", StringComparison.Ordinal) &&
                yours.Concat(saved).Any(c =>
                    string.Equals(c.Host, pair.Value.Host, StringComparison.OrdinalIgnoreCase) &&
                    c.Port == pair.Value.Port))
            {
                continue;
            }
            if (pair.Value.Paired)
            {
                trustedByCanonical.TryGetValue(pair.Key, out var meta);
                var targetList = meta?.Kind == Native.DeviceKindSaved ? saved : yours;
                targetList.Add(new DeviceCard
                {
                    Name = meta?.DisplayName ?? pair.Key,
                    CanonicalName = pair.Key,
                    PublicKeyHex = meta?.PublicKeyHex ?? string.Empty,
                    Kind = meta?.Kind,
                    Host = pair.Value.Host,
                    Port = pair.Value.Port,
                    Role = pair.Value.Role,
                    Security = pair.Value.Security,
                    IsKnown = true,
                    Paired = true,
                    IsNearby = true,
                    ShowDetails = details,
                });
            }
            else
            {
                nearby.Add(new DeviceCard
                {
                    Name = pair.Key,
                    CanonicalName = pair.Key,
                    Host = pair.Value.Host,
                    Port = pair.Value.Port,
                    Role = pair.Value.Role,
                    Security = pair.Value.Security,
                    IsKnown = false,
                    Paired = false,
                    IsNearby = true,
                    ShowDetails = details,
                });
            }
        }

        foreach (var card in yours.Concat(saved))
        {
            if (card.Kind == 0) card.Battery = BatteryLabel(card.PublicKeyHex);
        }
        var byName = StringComparer.CurrentCultureIgnoreCase;
        // The device you used last comes first; never-used ones follow by name.
        Comparison<DeviceCard> recentFirst = (left, right) =>
        {
            var byUse = right.LastUsedUnix.CompareTo(left.LastUsedUnix);
            return byUse != 0 ? byUse : byName.Compare(left.Name, right.Name);
        };
        yours.Sort(recentFirst);
        saved.Sort(recentFirst);
        foreach (var card in yours)
        {
            card.Preview = _previews.SlotFor(card.CardKey);
        }
        foreach (var card in yours.Concat(saved))
        {
            card.TakesDrop = _drops?.Find(card.PublicKeyHex) is not null;
        }
        nearby.Sort((left, right) => byName.Compare(left.Name, right.Name));
        var featured = yours.Concat(saved)
            .Where(card => card.IsNearby && !card.NeedsUpdate && !card.IsLoginScreen)
            .OrderByDescending(card => card.LastUsedUnix)
            .FirstOrDefault();
        if (featured != null)
        {
            featured.Featured = true;
        }
        Sync(_yours, yours);
        Sync(_saved, saved);
        Sync(_nearby, nearby);
        if (DevicesPlace.Visibility == Visibility.Visible && AppWindow.IsVisible)
        {
            _previews.Refresh(_yours, card => _openSessions.ContainsKey($"{card.Host}:{card.Port}"));
        }

        YoursSection.Visibility = _yours.Count > 0 ? Visibility.Visible : Visibility.Collapsed;
        SavedSection.Visibility = _saved.Count > 0 ? Visibility.Visible : Visibility.Collapsed;
        NearbySection.Visibility = _nearby.Count > 0 ? Visibility.Visible : Visibility.Collapsed;
        var empty = _yours.Count == 0 && _saved.Count == 0 && _nearby.Count == 0;
        UpdateEmptyHelp(empty);
        EmptyPanel.Visibility = empty
            ? Visibility.Visible
            : Visibility.Collapsed;
    }

    /// <summary>Brings <paramref name="list"/> to <paramref name="target"/> with few changes, so cards don't blink.</summary>
    private static void Sync(ObservableCollection<DeviceCard> list, List<DeviceCard> target)
    {
        for (var index = 0; index < target.Count; index++)
        {
            var wanted = target[index];
            if (index < list.Count && list[index].SameAs(wanted))
            {
                continue;
            }
            var at = -1;
            for (var probe = index; probe < list.Count; probe++)
            {
                if (list[probe].Name == wanted.Name && list[probe].Host == wanted.Host)
                {
                    at = probe;
                    break;
                }
            }
            if (at == index)
            {
                list[index] = wanted;
            }
            else if (at > index)
            {
                list.RemoveAt(at);
                list.Insert(index, wanted);
            }
            else
            {
                list.Insert(index, wanted);
            }
        }
        while (list.Count > target.Count)
        {
            list.RemoveAt(list.Count - 1);
        }
    }

    private DeviceCard? FindCard(string canonicalOrDisplayName) =>
        _yours.FirstOrDefault(card => card.CanonicalName == canonicalOrDisplayName || card.Name == canonicalOrDisplayName) ??
        _saved.FirstOrDefault(card => card.CanonicalName == canonicalOrDisplayName || card.Name == canonicalOrDisplayName) ??
        _nearby.FirstOrDefault(card => card.CanonicalName == canonicalOrDisplayName || card.Name == canonicalOrDisplayName);

    // ------------------------------------------------------------------
    // Devices: cards
    // ------------------------------------------------------------------

    /// Gives each card one spoken label and its right-click menu.
    private void DeviceGrid_ContainerContentChanging(
        ListViewBase sender,
        ContainerContentChangingEventArgs args)
    {
        if (args.InRecycleQueue || args.Item is not DeviceCard card)
        {
            return;
        }
        AutomationProperties.SetName(args.ItemContainer, card.AccessibleName);
        AutomationProperties.SetHelpText(args.ItemContainer, card.AccessibleHint);
        var key = string.IsNullOrEmpty(card.CanonicalName) ? card.Name : card.CanonicalName;
        args.ItemContainer.ContextFlyout = BuildCardMenu(key);
        if (SwipeOf(args.ItemContainer) is { } swipe)
        {
            swipe.Reset();
            swipe.Actions = () => SwipeActionsFor(key);
        }
        // Phase 2 D8: warm a connection while the pointer or focus rests on a
        // known device, so opening it is near-instant.
        var row = args.ItemContainer;
        row.PointerEntered -= HostRow_PointerEntered;
        row.PointerEntered += HostRow_PointerEntered;
        row.PointerExited -= HostRow_PointerExited;
        row.PointerExited += HostRow_PointerExited;
        row.PointerPressed -= HostRow_PointerPressed;
        row.PointerPressed += HostRow_PointerPressed;
        row.PointerReleased -= HostRow_PointerReleased;
        row.PointerReleased += HostRow_PointerReleased;
        row.GotFocus -= HostRow_GotFocus;
        row.GotFocus += HostRow_GotFocus;
        row.LostFocus -= HostRow_LostFocus;
        row.LostFocus += HostRow_LostFocus;
        row.AllowDrop = card.IsKnown;
        row.DragOver -= Card_DragOver;
        row.DragOver += Card_DragOver;
        row.Drop -= Card_Drop;
        row.Drop += Card_Drop;

        if (_animatedCards.Add(key) && new UISettings().AnimationsEnabled)
        {
            var visual = ElementCompositionPreview.GetElementVisual(row);
            var compositor = visual.Compositor;
            var size = row.ActualSize;
            if (size.X > 0 && size.Y > 0)
            {
                visual.CenterPoint = new Vector3(size.X / 2f, size.Y / 2f, 0f);
            }
            var spring = compositor.CreateSpringVector3Animation();
            spring.InitialValue = new Vector3(0.95f, 0.95f, 1f);
            spring.FinalValue = Vector3.One;
            spring.DampingRatio = 0.82f;
            spring.Period = TimeSpan.FromMilliseconds(42);
            visual.StartAnimation("Scale", spring);

            var fade = compositor.CreateScalarKeyFrameAnimation();
            fade.InsertKeyFrame(0f, 0f);
            fade.InsertKeyFrame(1f, 1f);
            fade.Duration = TimeSpan.FromMilliseconds(180);
            visual.StartAnimation("Opacity", fade);
        }
    }

    private MenuFlyout BuildCardMenu(string canonicalName)
    {
        var menu = new MenuFlyout();
        menu.Opened += (_, _) => _cardMenuOpen = true;
        menu.Closed += (_, _) =>
        {
            _cardMenuOpen = false;
            // After the click it closed for has run.
            DispatcherQueue.TryEnqueue(Rebuild);
        };
        menu.Opening += (_, _) =>
        {
            menu.Items.Clear();
            var card = FindCard(canonicalName);
            if (card is null)
            {
                return;
            }
            var item = FindTrustedItem(card.PublicKeyHex);
            if (!card.IsFilesOnly)
            {
                var primary = new MenuFlyoutItem
                {
                    Text = Strings.Get(card.IsKnown ? "ui.open" : "ui.add")
                };
                primary.Click += (_, _) => OpenOrAdd(card);
                menu.Items.Add(primary);
            }
            if (item is not null && !card.IsNearby && !card.TakesDrop)
            {
                var wake = new MenuFlyoutItem { Text = Strings.Get("devices.wake") };
                wake.Click += (_, _) => _ = WakeDeviceAsync(card.CanonicalName, item);
                menu.Items.Add(wake);
            }
            if (CanSendFiles(card))
            {
                if (card.Kind == 0 && card.IsNearby && card.PublicKeyHex.Length == 64 && card.Role == "host")
                {
                    var listen = new MenuFlyoutItem { Text = Strings.Get("session.listen_here") };
                    listen.Click += (_, _) => OpenDevice(card.Name, card.Host, card.Port, Native.AuthDevice,
                        string.Empty, listenKey: Convert.FromHexString(card.PublicKeyHex));
                    menu.Items.Add(listen);
                }
                var sendFiles = new MenuFlyoutItem { Text = Strings.Get("devices.send_files") };
                sendFiles.Click += (_, _) => _ = PickAndSendFilesToCardAsync(card);
                menu.Items.Add(sendFiles);
            }
            if (card.TakesDrop)
            {
                if (card.Kind == 0 && item is not null) AddQuickActions(menu, item);
                var showHere = new MenuFlyoutItem { Text = Strings.Get("devices.show_here") };
                showHere.Click += (_, _) => _ = ShowScreenOnAsync(card);
                menu.Items.Add(showHere);
            }
            if (!card.IsKnown && !card.NeedsUpdate)
            {
                var help = new MenuFlyoutItem { Text = Strings.Get("add.help_once") };
                help.Click += (_, _) => OpenDevice(card.Name, card.Host, card.Port, Native.AuthOneOff, string.Empty);
                menu.Items.Add(help);
            }
            if (item is not null)
            {
                menu.Items.Add(new MenuFlyoutSeparator());
                var rename = new MenuFlyoutItem { Text = Strings.Get("devices.rename") };
                rename.Click += (_, _) => _ = EditNicknameAsync(item);
                menu.Items.Add(rename);
                var access = new MenuFlyoutItem { Text = Strings.Get("devices.access") };
                access.Click += (_, _) => _ = EditAccessAsync(item);
                menu.Items.Add(access);
                var remove = new MenuFlyoutItem { Text = Strings.Get("devices.remove") };
                remove.Click += (_, _) => _ = RevokeDeviceAsync(item);
                menu.Items.Add(remove);
            }
            else if (card.IsKnown && _memory.Contains(card.CanonicalName))
            {
                menu.Items.Add(new MenuFlyoutSeparator());
                var forget = new MenuFlyoutItem { Text = Strings.Get("main.remove_from_list") };
                forget.Click += (_, _) => ForgetCard(card);
                menu.Items.Add(forget);
            }
            if (card.ShowDetails)
            {
                menu.Items.Add(new MenuFlyoutSeparator());
                menu.Items.Add(new MenuFlyoutItem
                {
                    Text = $"{card.Detail} · {card.Role} · {card.Security}",
                    IsEnabled = false,
                });
            }
        };
        return menu;
    }

    private void DeviceGrid_ItemClick(object sender, ItemClickEventArgs e)
    {
        if (e.ClickedItem is not DeviceCard card ||
            SwipeOf((sender as ListViewBase)?.ContainerFromItem(card))?.TakesClick() == true)
        {
            return;
        }
        OpenOrAdd(card);
    }

    /// One primary action per card: open a paired device or add one nearby.
    private void OpenOrAdd(DeviceCard card)
    {
        var clicked = Stopwatch.GetTimestamp();
        if (card.NeedsUpdate)
        {
            ShowDevicesInfo(
                Strings.Format("main.old_version", card.Name),
                InfoBarSeverity.Warning);
            return;
        }
        if (card.IsKnown)
        {
            if (card.IsFilesOnly)
            {
                _ = PickAndSendFilesToCardAsync(card);
                return;
            }
            if (!card.IsNearby || string.IsNullOrWhiteSpace(card.Host))
            {
                ShowDevicesInfo(
                    Strings.Format("devices.not_sharing", card.Name),
                    InfoBarSeverity.Informational);
                return;
            }
            var container = (YoursGrid.ContainerFromItem(card) ?? SavedGrid.ContainerFromItem(card)) as UIElement;
            if (container is not null)
            {
                AnimateCardScale(container, 1.0f);
            }
            OpenDevice(card.Name, card.Host, card.Port, Native.AuthDevice, string.Empty, clicked: clicked);
            return;
        }
        var name = card.Name;
        var host = card.Host;
        var port = card.Port;
        _ = AddDeviceAsync(host, port, name, (peerName, status, downgraded) =>
        {
            var rememberedName = string.IsNullOrWhiteSpace(peerName) ? name : peerName;
            if (status == Native.PairingPairedOnce)
            {
                // Just this once: open it now, keep nothing.
                if (downgraded)
                {
                    ShowDevicesInfo(Strings.Get("pairing.downgraded_once"), InfoBarSeverity.Informational);
                }
                OpenDevice(rememberedName, host, port, Native.AuthDevice, string.Empty);
                return;
            }
            if (!string.Equals(rememberedName, name, StringComparison.Ordinal))
            {
                _memory.Forget(name, host, port);
                if (_found.TryGetValue(name, out var existing))
                {
                    _found.Remove(name);
                    _found[rememberedName] = existing with { Paired = true };
                }
            }
            else if (_found.TryGetValue(rememberedName, out var exact))
            {
                _found[rememberedName] = exact with { Paired = true };
            }
            _memory.Remember(rememberedName, host, port);
            RefreshTrustedDevices(_hostPairingOpen);
            Rebuild();
            BloomCard(rememberedName);
            if (downgraded)
            {
                ShowDevicesInfo(Strings.Get("pairing.downgraded_saved"), InfoBarSeverity.Informational);
            }
            else if (status == Native.PairingPairedMine)
            {
                ShowDevicesInfo(Strings.Format("pairing.added_mine", rememberedName), InfoBarSeverity.Success);
            }
            else
            {
                ShowDevicesInfo(Strings.Format("pairing.added_saved", rememberedName), InfoBarSeverity.Success);
            }
        });
    }

    /// <summary>
    /// Whether the device is a Mac this PC paired with, by its name or the
    /// name it was given here. Unknown devices keep their keys as pressed.
    /// </summary>
    private bool IsPairedMac(string name) =>
        !string.IsNullOrWhiteSpace(name) &&
        ReadTrustedDevices().Any(item =>
            item.Platform == PlatformMacOs &&
            (string.Equals(item.CanonicalName, name, StringComparison.OrdinalIgnoreCase) ||
             string.Equals(item.DisplayName, name, StringComparison.OrdinalIgnoreCase)));

    /// <summary>The trust store's platform byte for macOS (oyna-core <c>Platform</c>).</summary>
    private const byte PlatformMacOs = 2;

    private readonly Dictionary<string, SessionWindow> _openSessions = new(StringComparer.OrdinalIgnoreCase);
    private readonly CardPreviews _previews = new(Microsoft.UI.Dispatching.DispatcherQueue.GetForCurrentThread());

    private void OpenDevice(
        string name,
        string host,
        ushort port,
        int auth,
        string code,
        IReadOnlyList<string>? initialFiles = null, byte[]? listenKey = null, long? clicked = null)
    {
        var start = clicked ?? Stopwatch.GetTimestamp();
        var (codec, codecMask) = SelectedCodec();
        var options = new SessionOptions
        {
            StartedAt = start,
            FromCard = clicked.HasValue,
            ShowDetails = _memory.ShowDetails,
            Host = host,
            Port = port,
            DisplayName = name,
            Auth = auth,
            PairingCode = auth == Native.AuthPinned ? code : string.Empty,
            Codec = codec,
            CodecMask = codecMask,
            InitialFilesToSend = initialFiles,
            ListenKey = listenKey,
            IsMine = _yours.Any(card =>
                (string.Equals(card.Host, host, StringComparison.OrdinalIgnoreCase) && card.Port == port) ||
                string.Equals(card.Name, name, StringComparison.OrdinalIgnoreCase)),
            HostIsMac = IsPairedMac(name),
        };
        var sessionKey = $"{host}:{port}";
        if (_openSessions.TryGetValue(sessionKey, out var existing))
        {
            existing.Activate();
        }
        else
        {
            var window = new SessionWindow(options);
            // Hand ownership to the native connect worker before Activate
            // moves focus. It validates identity, options and expiry itself.
            if (auth == Native.AuthDevice && listenKey == null && _hoverTarget == (host, port))
                _hoverTarget = null;
            else
                CancelPreconnect();
            _openSessions[sessionKey] = window;
            UpdateClipboardSessions();
            window.Closed += (_, _) =>
            {
                _openSessions.Remove(sessionKey);
                UpdateClipboardSessions();
            };
            window.Activate();
            window.Start();
        }
        // Start the native handshake before persisting the recents list.
        _memory.MarkUsed(name);
    }

    private void ShowDevicesInfo(string message, InfoBarSeverity severity, ButtonBase? action = null)
    {
        DevicesInfo.ActionButton = action;
        DevicesInfo.Severity = severity;
        DevicesInfo.Message = message;
        DevicesInfo.IsOpen = true;
    }

    // ------------------------------------------------------------------
    // This PC
    // ------------------------------------------------------------------

    private async void ShareToggle_Toggled(object sender, RoutedEventArgs e)
    {
        if (_shareBusy)
        {
            return;
        }
        _shareBusy = true;
        try
        {
            if (ShareToggle.IsOn)
            {
                await StartSharingAsync(fromUserToggle: true);
            }
            else
            {
                await StopSharingAsync();
            }
        }
        finally
        {
            _shareBusy = false;
        }
    }

    private bool _hostChanging;

    private void UpdateClipboardSessions() =>
        _drops?.Clipboard.SetSessions(_host, _hostChanging || _openSessions.Count != 0);

    private async Task StartSharingAsync(bool fromUserToggle = false)
    {
        if (_host != IntPtr.Zero)
        {
            return;
        }
        _hostChanging = true;
        UpdateClipboardSessions();
        ShareStatusText.Text = Strings.Get("main.turning_on");
        ShareToggle.IsEnabled = false;
        try
        {
            var (handle, error) = await Task.Run(() =>
            {
                var started = StartHost(out var code);
                return (started, code);
            });
            if (handle == IntPtr.Zero)
            {
                ShareStatusText.Text = Strings.Get("main.share_failed");
                Log.Write("host", $"start failed ({error}): {Native.LastError()}");
                ShareToggle.IsOn = false;
                return;
            }
            _host = handle;
            _lastHostState = -1;
            _hostTimer.Start();
            if (string.IsNullOrWhiteSpace(App.InstanceId) && _memory.ShareAtSignIn)
            {
                Autostart.Enable();
            }
            Log.Write("host", "sharing started");
            UpdateMatchSession();
            RefreshShareStatus();
            _ = EnsureFirewallForSharingAsync(autoPrompt: fromUserToggle);
        }
        catch (Exception exception)
        {
            ShareStatusText.Text = Strings.Get("main.share_failed");
            Log.Write("host", exception.ToString());
            ShareToggle.IsOn = false;
        }
        finally
        {
            _hostChanging = false;
            UpdateClipboardSessions();
            ShareToggle.IsEnabled = true;
        }
    }

    private async Task StopSharingAsync()
    {
        if (string.IsNullOrWhiteSpace(App.InstanceId))
        {
            Autostart.Disable();
        }
        _hostTimer.Stop();
        ShareFirewallBanner.IsOpen = false;
        _sendingFiles = false;
        SendFilesButton.IsEnabled = true;
        SendFilesCard.Visibility = Visibility.Collapsed;
        var handle = _host;
        _hostChanging = handle != IntPtr.Zero;
        _host = IntPtr.Zero;
        UpdateClipboardSessions();
        ShowSharingOff();
        // Nobody can be connected once sharing is off; drop "Connected now".
        _lastViewerCount = -1;
        RefreshTrustedDevices();
        if (handle == IntPtr.Zero)
        {
            return;
        }
        ShareStatusText.Text = Strings.Get("main.turning_off");
        ShareToggle.IsEnabled = false;
        try
        {
            await Task.Run(() =>
            {
                Native.oyna_host_stop(handle);
                Native.oyna_host_free(handle);
            });
            ShowSharingOff();
            _hostChanging = false;
            UpdateClipboardSessions();
            Log.Write("host", "sharing stopped");
        }
        catch (Exception exception)
        {
            ShareStatusText.Text = Strings.Get("main.share_stop_failed");
            Log.Write("host", exception.ToString());
        }
        finally
        {
            ShareToggle.IsEnabled = true;
        }
    }

    private void MatchSessionToggle_Toggled(object sender, RoutedEventArgs e)
    {
        if (_matchSessionUpdating)
        {
            return;
        }
        _matchScreen.Session = MatchSessionToggle.IsOn;
        _matchScreen.Save();
        UpdateMatchSession();
    }

    private void UpdateMatchSession()
    {
        _matchSessionUpdating = true;
        MatchSessionToggle.IsOn = _matchScreen.IsOn;
        _matchSessionUpdating = false;

        if (Native.oyna_virtual_display_available() == 0)
        {
            MatchSessionPanel.Visibility = Visibility.Collapsed;
            return;
        }
        MatchSessionPanel.Visibility = Visibility.Visible;

        var sharing = _host != IntPtr.Zero;
        MatchSessionToggle.IsEnabled = !sharing;
        if (sharing)
        {
            MatchSessionText.Text = _matchScreen.IsOn
                ? Strings.Get("main.match_on_now")
                : Strings.Get("main.match_off_now");
            return;
        }
        MatchSessionText.Text = _matchScreen.IsOn
            ? Strings.Get("main.match_on_next")
            : Strings.Get("main.match_off_next");
    }

    private SharingBanner? _watchingBanner;

    /// <summary>
    /// The always-on-top banner while someone is on this PC: who it is, what
    /// they can do, and Stop in one press. It stays out of the way otherwise.
    /// </summary>
    private void UpdateWatchingBanner(HostStatus status)
    {
        if (status.Viewers == 0)
        {
            HideWatchingBanner();
            return;
        }
        if (_watchingBanner is null)
        {
            _watchingBanner = new SharingBanner();
            _watchingBanner.PauseClicked += ToggleHostPause;
            _watchingBanner.StopClicked += () =>
            {
                Log.Write("host", "sharing stopped from the banner");
                ShareToggle.IsOn = false;
            };
        }
        _watchingBanner.Update(status.Viewers, status.Controlling, status.Paused != 0, ReadViewerName());
        _watchingBanner.ShowAtTop();
    }

    private void HideWatchingBanner() => _watchingBanner?.HideBanner();

    private unsafe string ReadViewerName()
    {
        if (_host == IntPtr.Zero)
        {
            return "";
        }
        var buffer = new byte[256];
        fixed (byte* pointer = buffer)
        {
            if (Native.oyna_host_viewer_name(_host, pointer, (UIntPtr)buffer.Length) != 0)
            {
                return "";
            }
        }
        var length = Array.IndexOf(buffer, (byte)0);
        var name = System.Text.Encoding.UTF8.GetString(buffer, 0, length < 0 ? buffer.Length : length);
        return name == "Guest" ? Strings.Get("history.guest") : name;
    }

    private void ShowSharingOff()
    {
        HideWatchingBanner();
        if (_matchScreen.Session is not null)
        {
            _matchScreen.Session = null;
            _matchScreen.Save();
        }
        UpdateMatchSession();
        ShareStatusText.Text = Strings.Get("main.share_status");
        _hostPairingOpen = false;
        RefreshTrustedDevices(pairingOpen: false);
        AllowPairingButton.IsEnabled = false;
        WatchingBadge.Visibility = Visibility.Collapsed;
        HideSharingBeacon();
        UpdateHostQr(pairingOpen: false);
    }

    private unsafe IntPtr StartHost(out int error)
    {
        var deviceDir = NativeStrings.Utf8(App.DeviceDirectory);
        var instanceName = NativeStrings.Utf8(App.DeviceName);
        try
        {
            var config = new HostConfig
            {
                Port = App.HostPort,
                Fps = 60,
                BitrateKbps = 50_000,
                ViewOnly = 0,
                AllowPairing = 0,
                DeviceDir = deviceDir,
                InstanceName = instanceName,
                MatchScreen = _matchScreen.IsOn
                    ? Native.MatchScreenViewer
                    : Native.MatchScreenOff,
                MatchConfirmed = _matchScreen.Confirmed ? (byte)1 : (byte)0,
            };
            return Native.oyna_host_start(&config, out error);
        }
        finally
        {
            if (deviceDir != IntPtr.Zero)
            {
                Marshal.FreeHGlobal(deviceDir);
            }
            if (instanceName != IntPtr.Zero)
            {
                Marshal.FreeHGlobal(instanceName);
            }
        }
    }

    private void MaybeOfferControllerDriver(HostStatus status)
    {
        ShowControllerDriverStatus(status.ControllerDriver);
        var refused = status.PadsRefused;
        var increased = refused > _lastPadsRefused;
        _lastPadsRefused = refused;
        if (!increased)
        {
            return;
        }
        if (status.ControllerDriver == ControllerDriver.Missing)
        {
            ControllerDriverInfo.IsOpen = true;
        }
        if (_driverPromptShown)
        {
            return;
        }
        switch (status.ControllerDriver)
        {
            case ControllerDriver.Missing:
                _driverPromptShown = true;
                _ = OfferControllerDriverAsync();
                break;
            case ControllerDriver.Failed:
                Log.Write("host", $"controller driver probe failed: {ReadControllerDriverDetail()}");
                break;
            default:
                break;
        }
    }

    private void ShowControllerDriverStatus(int driver)
    {
        switch (driver)
        {
            case ControllerDriver.Ready:
                var version = ReadControllerDriverDetail();
                ControllerDriverText.Text = string.IsNullOrWhiteSpace(version)
                    ? Strings.Get("main.driver_installed")
                    : version.StartsWith("ViGEmBus", StringComparison.OrdinalIgnoreCase)
                        ? version
                        : $"ViGEmBus {version}";
                ControllerDriverIcon.Foreground = (Microsoft.UI.Xaml.Media.Brush)Application.Current.Resources["SystemFillColorSuccessBrush"];
                ControllerDriverIcon.Glyph = "";
                ControllerDriverIcon.Visibility = Visibility.Visible;
                InstallControllerDriverButton.Visibility = Visibility.Collapsed;
                ControllerDriverInfo.IsOpen = false;
                _driverNote = null;
                break;
            case ControllerDriver.Missing:
                ControllerDriverText.Text = _driverNote
                    ?? Strings.Get("main.driver_missing");
                ControllerDriverIcon.Foreground = (Microsoft.UI.Xaml.Media.Brush)Application.Current.Resources["SystemFillColorCautionBrush"];
                ControllerDriverIcon.Glyph = "";
                ControllerDriverIcon.Visibility = Visibility.Visible;
                InstallControllerDriverButton.Visibility = Visibility.Visible;
                break;
            default:
                ControllerDriverText.Text = Strings.Get("main.driver_check_failed");
                ControllerDriverIcon.Visibility = Visibility.Collapsed;
                InstallControllerDriverButton.Visibility = Visibility.Collapsed;
                break;
        }
    }

    private async void InstallControllerDriver_Click(object sender, RoutedEventArgs e)
    {
        InstallControllerDriverButton.IsEnabled = false;
        try
        {
            var bundled = ControllerDriver.BundledInstaller() is not null;
            if (!await ControllerDriver.InstallAsync())
            {
                Log.Write("host", "controller driver install could not start");
                _driverNote = Strings.Get("main.driver_install_failed");
            }
            else if (!bundled)
            {
                _driverNote = Strings.Get("main.driver_download");
            }
            if (_driverNote is not null)
            {
                ControllerDriverText.Text = _driverNote;
            }
        }
        finally
        {
            InstallControllerDriverButton.IsEnabled = true;
        }
    }

    private async Task OfferControllerDriverAsync()
    {
        var root = await EnsureShownAsync(toFront: true);
        if (root is null)
        {
            return;
        }
        var dialog = new ContentDialog
        {
            Title = Strings.Get("main.driver_dialog_title"),
            Content = new TextBlock
            {
                Text = Strings.Get("main.driver_dialog_body"),
                TextWrapping = TextWrapping.Wrap,
            },
            PrimaryButtonText = Strings.Get("main.driver_install"),
            CloseButtonText = Strings.Get("common.not_now"),
            DefaultButton = ContentDialogButton.Primary,
            XamlRoot = root,
        };
        var answer = await _dialogs.ShowAsync(dialog);
        if (answer != ContentDialogResult.Primary)
        {
            Log.Write("host", "controller driver install declined");
            return;
        }
        if (!await ControllerDriver.InstallAsync())
        {
            Log.Write("host", "controller driver install could not start");
        }
    }

    private string ReadControllerDriverDetail()
    {
        if (_host == IntPtr.Zero)
        {
            return string.Empty;
        }
        var buffer = new byte[256];
        if (Native.oyna_host_controller_driver_detail(_host, buffer, (UIntPtr)buffer.Length) != 0)
        {
            return string.Empty;
        }
        var end = Array.IndexOf(buffer, (byte)0);
        return Encoding.UTF8.GetString(buffer, 0, end < 0 ? buffer.Length : end);
    }

    private void RefreshShareStatus()
    {
        UpdateClipboardSessions();
        if (_host == IntPtr.Zero)
        {
            return;
        }
        if (Native.oyna_host_status(_host, out var status) != 0)
        {
            return;
        }
        if (status.FilesPending > 0 && status.FilesPending != _lastFilesPending)
        {
            _lastFilesPending = status.FilesPending;
            FilesInfo.Message = status.FilesPending == 1
                ? Strings.Get("main.files_one")
                : Strings.Format("main.files_many", status.FilesPending);
            FilesInfo.IsOpen = true;
            Log.Write("host", $"received {status.FilesPending} files");
        }
        MaybeOfferControllerDriver(status);
        RefreshSendFiles(status);
        var stateChanged = status.State != _lastHostState;
        _lastHostState = status.State;
        switch (status.State)
        {
            case Native.HostRunning:
                ShareStatusText.Text = status.Viewers switch
                {
                    _ when status.Paused != 0 => Strings.Get("main.share_paused"),
                    0 => Strings.Get("main.share_on"),
                    1 => Strings.Get("main.share_on_one"),
                    _ => Strings.Format("main.share_on_many", status.Viewers),
                };
                WatchingBadge.Value = (int)Math.Min(status.Viewers, 99);
                WatchingBadge.Visibility = status.Viewers > 0 ? Visibility.Visible : Visibility.Collapsed;
                var beaconColor = status.Paused != 0
                    ? Windows.UI.Color.FromArgb(0xFF, 0xF5, 0x9E, 0x0B)
                    : Windows.UI.Color.FromArgb(0xFF, 0x22, 0xC5, 0x5E);
                var beaconLabel = status.Paused != 0
                    ? Strings.Get("main.beacon_paused")
                    : status.Viewers > 0
                        ? Strings.Format("main.beacon_watching", status.Viewers)
                        : Strings.Get("main.sharing_pane_beacon_tip");
                UpdateSharingBeacon(beaconLabel, beaconColor, status.Paused != 0);
                UpdateWatchingBanner(status);
                _hostPairingOpen = status.PairingOpen != 0;
                if ((int)status.Trusted != _lastTrustedCount || status.Viewers != _lastViewerCount)
                {
                    _lastViewerCount = status.Viewers;
                    RefreshTrustedDevices(_hostPairingOpen);
                    Rebuild();
                }
                else
                {
                    TrustedText.Text = FormatTrustedText(_myDevices.Count + _savedDevices.Count, _hostPairingOpen);
                }
                AllowPairingButton.IsEnabled = status.PairingOpen == 0;
                UpdateHostQr(status.PairingOpen != 0);
                break;
            case Native.HostFailed:
                if (ShareToggle.IsOn)
                {
                    _shareBusy = true;
                    try
                    {
                        ShareToggle.IsOn = false;
                    }
                    finally
                    {
                        _shareBusy = false;
                    }
                }
                if (string.IsNullOrWhiteSpace(App.InstanceId))
                {
                    Autostart.Disable();
                }
                HideWatchingBanner();
                ShareStatusText.Text = Strings.Get("main.share_stopped");
                AllowPairingButton.IsEnabled = false;
                WatchingBadge.Visibility = Visibility.Collapsed;
                HideSharingBeacon();
                UpdateHostQr(pairingOpen: false);
                if (stateChanged)
                {
                    Log.Write("host", $"sharing failed: {ReadHostError()}");
                }
                break;
            case Native.HostStopping:
                HideWatchingBanner();
                ShareStatusText.Text = Strings.Get("main.turning_off");
                AllowPairingButton.IsEnabled = false;
                WatchingBadge.Visibility = Visibility.Collapsed;
                UpdateHostQr(pairingOpen: false);
                break;
            default:
                ShowSharingOff();
                break;
        }
    }

    private unsafe string ReadHostError()
    {
        var buffer = new byte[512];
        fixed (byte* pointer = buffer)
        {
            Native.oyna_host_error(_host, pointer, (UIntPtr)buffer.Length);
        }
        return Encoding.UTF8.GetString(buffer).TrimEnd('\0');
    }

    /// <summary>Whether a send from this PC is on its way; the button waits for it.</summary>
    private bool _sendingFiles;

    /// <summary>
    /// The "Send files" card follows who is connected, and shows how the last
    /// send ended once the engine knows.
    /// </summary>
    private unsafe void RefreshSendFiles(HostStatus status)
    {
        var connected = status.State == Native.HostRunning && status.Viewers > 0;
        SendFilesCard.Visibility = connected || _sendingFiles ? Visibility.Visible : Visibility.Collapsed;
        if (connected && !_sendingFiles)
        {
            var name = ReadViewerName();
            SendFilesTitle.Text = string.IsNullOrEmpty(name)
                ? Strings.Get("main.send_files_title")
                : Strings.Format("main.send_files_to", name);
        }
        var buffer = new byte[512];
        int state;
        fixed (byte* pointer = buffer)
        {
            if (Native.oyna_host_send_result(_host, pointer, (UIntPtr)buffer.Length, out state) != 0)
            {
                return;
            }
        }
        if (state == Native.SendNone)
        {
            return;
        }
        var end = Array.IndexOf(buffer, (byte)0);
        var message = Encoding.UTF8.GetString(buffer, 0, end < 0 ? buffer.Length : end);
        _sendingFiles = false;
        SendFilesButton.IsEnabled = true;
        SendFilesText.Text = message;
        Log.Write("host", state == Native.SendDelivered ? "files sent" : "files not sent");
    }

    private async void SendFiles_Click(object sender, RoutedEventArgs e)
    {
        if (_host == IntPtr.Zero || _sendingFiles)
        {
            return;
        }
        var picker = new FileOpenPicker();
        picker.FileTypeFilter.Add("*");
        WinRT.Interop.InitializeWithWindow.Initialize(picker, WinRT.Interop.WindowNative.GetWindowHandle(this));
        var files = await picker.PickMultipleFilesAsync();
        if (files is null || files.Count == 0 || _host == IntPtr.Zero)
        {
            return;
        }
        var paths = files.Where(f => !string.IsNullOrEmpty(f.Path)).Select(f => f.Path).Take(256).ToList();
        if (paths.Count == 0)
        {
            SendFilesText.Text = Strings.Get("main.send_files_bad");
            return;
        }
        var (code, name) = SendFilesNative(paths);
        switch (code)
        {
            case Native.Ok:
                _sendingFiles = true;
                SendFilesButton.IsEnabled = false;
                SendFilesText.Text = paths.Count == 1
                    ? Strings.Format("main.sending_one", Path.GetFileName(paths[0]), name)
                    : Strings.Format("main.sending_many", paths.Count, name);
                Log.Write("host", $"sending {paths.Count} files");
                break;
            case Native.ErrorNotConnected:
                SendFilesText.Text = Strings.Get("main.send_none_connected");
                break;
            default:
                SendFilesText.Text = Strings.Get("main.send_busy");
                break;
        }
    }

    private unsafe (int Code, string Name) SendFilesNative(IReadOnlyList<string> paths)
    {
        var handles = new IntPtr[paths.Count];
        try
        {
            for (var index = 0; index < paths.Count; index++)
            {
                handles[index] = Marshal.StringToCoTaskMemUTF8(paths[index]);
            }
            var nameBuffer = new byte[256];
            int code;
            fixed (IntPtr* list = handles)
            fixed (byte* name = nameBuffer)
            {
                code = Native.oyna_host_send_files(_host, list, (uint)handles.Length, name, (UIntPtr)nameBuffer.Length);
            }
            var end = Array.IndexOf(nameBuffer, (byte)0);
            var text = Encoding.UTF8.GetString(nameBuffer, 0, end < 0 ? nameBuffer.Length : end);
            return (code, string.IsNullOrEmpty(text) ? Strings.Get("main.the_device") : text);
        }
        finally
        {
            foreach (var handle in handles)
            {
                if (handle != IntPtr.Zero)
                {
                    Marshal.FreeCoTaskMem(handle);
                }
            }
        }
    }

    private void ShowFiles_Click(object sender, RoutedEventArgs e)
    {
        var folder = DropCenter.Folder;
        try
        {
            Process.Start(new ProcessStartInfo
            {
                FileName = "explorer.exe",
                Arguments = $"\"{folder}\"",
                UseShellExecute = false,
            });
        }
        catch (Exception ex)
        {
            Log.Write("host", $"show files failed: {ex.Message}");
        }
    }

    private void FilesInfo_CloseButtonClick(InfoBar sender, object args)
    {
        _lastFilesPending = 0;
        if (_host != IntPtr.Zero)
        {
            Native.oyna_host_ack_files(_host);
        }
    }

    private void AllowPairing_Click(object sender, RoutedEventArgs e)
    {
        if (_host == IntPtr.Zero)
        {
            TrustedText.Text = Strings.Get("main.share_first");
            return;
        }
        if (Native.oyna_host_allow_pairing(_host) == Native.Ok)
        {
            TrustedText.Text = Strings.Get("main.pairing_open");
            AllowPairingButton.IsEnabled = false;
            UpdateHostQr(pairingOpen: true);
            Log.Write("host", "pairing offer opened");
        }
        else
        {
            TrustedText.Text = Strings.Get("main.pairing_failed");
            Log.Write("host", $"pairing offer failed: {Native.LastError()}");
        }
    }

    private void UpdateHostQr(bool pairingOpen)
    {
        if (pairingOpen && _host != IntPtr.Zero)
        {
            var qr = QrCodeRenderer.RenderQrFromHost(_host);
            if (qr is not null)
            {
                HostQrImage.Source = qr;
                HostQrContainer.Visibility = Visibility.Visible;
                return;
            }
        }
        HostQrImage.Source = null;
        HostQrContainer.Visibility = Visibility.Collapsed;
    }

    private static string FormatTrustedText(int count, bool pairingOpen)
    {
        var baseText = count switch
        {
            0 => Strings.Get("main.trusted"),
            1 => Strings.Get("main.paired_one"),
            _ => Strings.Format("main.paired_many", count),
        };
        return pairingOpen
            ? Strings.Format("main.paired_open", baseText)
            : baseText;
    }

    private (int MyDevicesCount, uint SoftCap) ReadMyDevicesCountAndCap()
    {
        var items = ReadTrustedDevices();
        var count = items.Count(item => item.Kind == Native.DeviceKindPersonal);
        var cap = App.Identity != IntPtr.Zero ? Native.oyna_identity_my_devices_soft_cap() : 8u;
        return (count, cap == 0 ? 8u : cap);
    }

    private unsafe List<TrustedDeviceItem> ReadTrustedDevices()
    {
        var items = new List<TrustedDeviceItem>();
        if (App.Identity == IntPtr.Zero ||
            Native.oyna_identity_trusted_count(App.Identity, out var count) != Native.Ok)
        {
            return items;
        }
        var nameBuf = stackalloc byte[256];
        var nicknameBuf = stackalloc byte[256];
        var keyBuf = stackalloc byte[32];
        for (uint index = 0; index < count; index++)
        {
            if (Native.oyna_identity_trusted_get(
                    App.Identity,
                    index,
                    nameBuf,
                    256,
                    out var platform,
                    out var control,
                    keyBuf) != Native.Ok)
            {
                continue;
            }
            var canonicalName = Marshal.PtrToStringUTF8((IntPtr)nameBuf) ?? string.Empty;
            if (string.IsNullOrWhiteSpace(canonicalName))
            {
                canonicalName = Strings.Get("main.unnamed");
            }
            byte kind = Native.DeviceKindPersonal;
            byte askEachTime = 0;
            byte permissionsBits = control != 0 ? Native.PermAllPersonal : Native.PermView;
            ulong lastSeen = 0;
            var nickname = string.Empty;
            if (Native.oyna_identity_trusted_meta(
                    App.Identity,
                    index,
                    out var readKind,
                    out var readAsk,
                    out var readPerms,
                    out var readLastSeen,
                    nicknameBuf,
                    256) == Native.Ok)
            {
                kind = readKind;
                askEachTime = readAsk;
                permissionsBits = readPerms;
                lastSeen = readLastSeen;
                nickname = Marshal.PtrToStringUTF8((IntPtr)nicknameBuf) ?? string.Empty;
            }
            var keyBytes = new byte[32];
            new ReadOnlySpan<byte>(keyBuf, 32).CopyTo(keyBytes);
            var displayName = string.IsNullOrWhiteSpace(nickname) ? canonicalName : nickname;
            var connected = false;
            if (_host != IntPtr.Zero &&
                Native.oyna_host_device_connected(_host, keyBuf, out var connectedByte) == Native.Ok)
            {
                connected = connectedByte != 0;
            }
            var subtitle = BuildDeviceSubtitle(canonicalName, nickname, kind, permissionsBits) +
                " · " + DevicePresence.Describe(connected, lastSeen, (ulong)DateTimeOffset.UtcNow.ToUnixTimeSeconds());
            items.Add(new TrustedDeviceItem(
                canonicalName,
                nickname,
                displayName,
                subtitle,
                Convert.ToHexString(keyBytes),
                kind,
                askEachTime != 0,
                permissionsBits,
                lastSeen,
                platform));
        }
        return items;
    }

    private static string BuildDeviceSubtitle(string canonicalName, string nickname, byte kind, byte permissionsBits)
    {
        var parts = new List<string>();
        if (!string.IsNullOrWhiteSpace(nickname) &&
            !string.Equals(nickname, canonicalName, StringComparison.Ordinal))
        {
            parts.Add(canonicalName);
        }
        if (kind == Native.DeviceKindPersonal)
        {
            parts.Add(Strings.Get("main.perm_mine"));
        }
        else
        {
            var perms = new List<string> { Strings.Get("main.perm_view"), Strings.Get("main.perm_control") };
            if ((permissionsBits & Native.PermClipboard) != 0)
            {
                perms.Add(Strings.Get("devices.clipboard"));
            }
            if ((permissionsBits & Native.PermFiles) != 0)
            {
                perms.Add(Strings.Get("devices.files"));
            }
            parts.Add(string.Join(", ", perms));
        }
        return string.Join(" · ", parts);
    }

    private TrustedDeviceItem? FindTrustedItem(string publicKeyHex) =>
        _myDevices.FirstOrDefault(item => string.Equals(item.PublicKeyHex, publicKeyHex, StringComparison.OrdinalIgnoreCase)) ??
        _savedDevices.FirstOrDefault(item => string.Equals(item.PublicKeyHex, publicKeyHex, StringComparison.OrdinalIgnoreCase));

    private void RefreshTrustedDevices(bool pairingOpen = false)
    {
        var items = ReadTrustedDevices();
        _updatingTrustedLists = true;
        try
        {
            _myDevices.Clear();
            _savedDevices.Clear();
            foreach (var item in items)
            {
                if (item.Kind == Native.DeviceKindSaved)
                {
                    _savedDevices.Add(item);
                }
                else
                {
                    _myDevices.Add(item);
                }
            }
            _lastTrustedCount = items.Count;
            MyDevicesListSection.Visibility = _myDevices.Count > 0 ? Visibility.Visible : Visibility.Collapsed;
            SavedDevicesListSection.Visibility = _savedDevices.Count > 0 ? Visibility.Visible : Visibility.Collapsed;
            TrustedText.Text = FormatTrustedText(items.Count, pairingOpen);
        }
        finally
        {
            _updatingTrustedLists = false;
        }

        UpdateStaleMyDevicesBanner();
        _drops?.Refresh();
    }

    private void UpdateStaleMyDevicesBanner()
    {
        var nowUnix = (ulong)DateTimeOffset.UtcNow.ToUnixTimeSeconds();
        var stale = _myDevices.Where(item =>
            item.LastSeen > 0 &&
            nowUnix > item.LastSeen &&
            (nowUnix - item.LastSeen) >= NinetyDaysSeconds &&
            !App.Onboarding.IsStaleDismissed(item.PublicKeyHex, nowUnix, NinetyDaysSeconds)).ToList();
        if (stale.Count == 0)
        {
            _staleMyDeviceKeys.Clear();
            StaleMyDevicesBanner.IsOpen = false;
            return;
        }
        _staleMyDeviceKeys = stale.Select(item => item.PublicKeyHex).ToList();
        var names = string.Join(", ", stale.Select(item => item.DisplayName));
        StaleMyDevicesBanner.Message = Strings.Format("devices.stale_banner", names);
        StaleMyDevicesBanner.IsOpen = true;
    }

    private void StaleKeep_Click(object sender, RoutedEventArgs e)
    {
        if (_staleMyDeviceKeys.Count > 0)
        {
            var nowUnix = (ulong)DateTimeOffset.UtcNow.ToUnixTimeSeconds();
            App.Onboarding.DismissStale(_staleMyDeviceKeys, nowUnix);
        }
        _staleMyDeviceKeys.Clear();
        StaleMyDevicesBanner.IsOpen = false;
    }

    private async void StaleRemove_Click(object sender, RoutedEventArgs e)
    {
        if (App.Identity == IntPtr.Zero || _staleMyDeviceKeys.Count == 0)
        {
            return;
        }
        var keysToRemove = _staleMyDeviceKeys.ToList();
        var names = keysToRemove
            .Select(FindTrustedItem)
            .Where(item => item is not null)
            .Select(item => item!.DisplayName)
            .ToList();
        var summary = names.Count > 0 ? string.Join(", ", names) : Strings.Get("main.these_devices");

        var root = await EnsureShownAsync(toFront: false);
        if (root is null)
        {
            return;
        }
        var confirm = new ContentDialog
        {
            Title = Strings.Get("devices.remove"),
            Content = new TextBlock
            {
                Text = Strings.Format("devices.remove_mine_confirm", summary),
                TextWrapping = TextWrapping.Wrap,
            },
            PrimaryButtonText = Strings.Get("devices.remove"),
            CloseButtonText = Strings.Get("common.cancel"),
            DefaultButton = ContentDialogButton.Close,
            XamlRoot = root,
        };
        if (await _dialogs.ShowAsync(confirm) != ContentDialogResult.Primary)
        {
            return;
        }
        foreach (var hex in keysToRemove)
        {
            if (TryParsePublicKey(hex, out var keyBytes))
            {
                var item = FindTrustedItem(hex);
                var status = await Task.Run(() => RevokeTrustedKey(App.Identity, keyBytes));
                if (status == Native.Ok && item is not null)
                {
                    _memory.Forget(item.CanonicalName);
                }
                else if (status != Native.Ok)
                {
                    Log.Write("trust", $"stale revoke failed ({status}): {Native.LastError()}");
                }
            }
        }
        RefreshTrustedDevices(_hostPairingOpen);
        Rebuild();
    }

    private async void SavedAskEachTime_Toggled(object sender, RoutedEventArgs e)
    {
        if (_updatingTrustedLists || sender is not ToggleSwitch toggle || toggle.Tag is not string hex || App.Identity == IntPtr.Zero)
        {
            return;
        }
        var item = FindTrustedItem(hex);
        if (item is null || item.AskEachTime == toggle.IsOn || !TryParsePublicKey(hex, out var keyBytes))
        {
            return;
        }
        var ask = toggle.IsOn;
        toggle.IsEnabled = false;
        try
        {
            var status = await Task.Run(() => SetAskEachTimeKey(App.Identity, keyBytes, ask));
            if (status != Native.Ok)
            {
                Log.Write("trust", $"set_ask_each_time failed ({status}): {Native.LastError()}");
            }
            RefreshTrustedDevices(_hostPairingOpen);
        }
        finally
        {
            toggle.IsEnabled = true;
        }
    }

    private async void SavedClipboard_Toggled(object sender, RoutedEventArgs e)
    {
        if (_updatingTrustedLists || sender is not ToggleSwitch toggle || toggle.Tag is not string hex || App.Identity == IntPtr.Zero)
        {
            return;
        }
        var item = FindTrustedItem(hex);
        if (item is null || item.ClipboardEnabled == toggle.IsOn || !TryParsePublicKey(hex, out var keyBytes))
        {
            return;
        }
        var bits = toggle.IsOn
            ? (byte)(item.PermissionsBits | Native.PermClipboard)
            : (byte)(item.PermissionsBits & ~Native.PermClipboard);
        await UpdatePermissionsAsync(toggle, keyBytes, bits);
    }

    private async void SavedFiles_Toggled(object sender, RoutedEventArgs e)
    {
        if (_updatingTrustedLists || sender is not ToggleSwitch toggle || toggle.Tag is not string hex || App.Identity == IntPtr.Zero)
        {
            return;
        }
        var item = FindTrustedItem(hex);
        if (item is null || item.FilesEnabled == toggle.IsOn || !TryParsePublicKey(hex, out var keyBytes))
        {
            return;
        }
        var bits = toggle.IsOn
            ? (byte)(item.PermissionsBits | Native.PermFiles)
            : (byte)(item.PermissionsBits & ~Native.PermFiles);
        await UpdatePermissionsAsync(toggle, keyBytes, bits);
    }

    private async Task UpdatePermissionsAsync(ToggleSwitch toggle, byte[] keyBytes, byte bits)
    {
        toggle.IsEnabled = false;
        try
        {
            var status = await Task.Run(() => SetPermissionsKey(App.Identity, keyBytes, bits));
            if (status != Native.Ok)
            {
                Log.Write("trust", $"set_permissions failed ({status}): {Native.LastError()}");
            }
            RefreshTrustedDevices(_hostPairingOpen);
        }
        finally
        {
            toggle.IsEnabled = true;
        }
    }

    private async void PromoteToMine_Click(object sender, RoutedEventArgs e)
    {
        if (sender is not Button button || button.Tag is not string hex)
        {
            return;
        }
        var item = FindTrustedItem(hex);
        if (item is null)
        {
            return;
        }
        button.IsEnabled = false;
        try
        {
            await PromoteDeviceAsync(item);
        }
        finally
        {
            button.IsEnabled = true;
        }
    }

    private async Task PromoteDeviceAsync(TrustedDeviceItem item)
    {
        if (App.Identity == IntPtr.Zero || !TryParsePublicKey(item.PublicKeyHex, out var keyBytes))
        {
            return;
        }
        var status = await Task.Run(() => PromoteToMineKey(App.Identity, keyBytes));
        if (status != Native.Ok)
        {
            Log.Write("trust", $"promote_to_mine failed ({status}): {Native.LastError()}");
            var err = Strings.Format("main.make_mine_failed", item.DisplayName, Strings.Get("common.try_again")).Trim();
            TrustedText.Text = err;
            ShowDevicesInfo(err, InfoBarSeverity.Warning);
            return;
        }
        Log.Write("trust", $"promoted {item.CanonicalName} to My Devices");
        RefreshTrustedDevices(_hostPairingOpen);
        Rebuild();
        ShowDevicesInfo(Strings.Format("pairing.added_mine", item.DisplayName), InfoBarSeverity.Success);
    }

    private async void RenameTrustedDevice_Click(object sender, RoutedEventArgs e)
    {
        if (sender is not Button button || button.Tag is not string hex)
        {
            return;
        }
        var item = FindTrustedItem(hex);
        if (item is not null)
        {
            await EditNicknameAsync(item);
        }
    }

    private async Task EditNicknameAsync(TrustedDeviceItem item)
    {
        if (App.Identity == IntPtr.Zero || !TryParsePublicKey(item.PublicKeyHex, out var keyBytes))
        {
            return;
        }
        var root = await EnsureShownAsync(toFront: false);
        if (root is null)
        {
            return;
        }
        var input = new TextBox
        {
            Text = item.Nickname,
            PlaceholderText = item.CanonicalName,
            MaxLength = 64,
        };
        var panel = new StackPanel { Spacing = 8 };
        panel.Children.Add(new TextBlock
        {
            Text = Strings.Get("devices.rename_hint"),
            TextWrapping = TextWrapping.Wrap,
            Foreground = (Microsoft.UI.Xaml.Media.Brush)Application.Current.Resources["TextFillColorSecondaryBrush"],
        });
        panel.Children.Add(input);

        var dialog = new ContentDialog
        {
            Title = Strings.Get("devices.rename_title"),
            Content = panel,
            PrimaryButtonText = Strings.Get("settings.save"),
            CloseButtonText = Strings.Get("common.cancel"),
            DefaultButton = ContentDialogButton.Primary,
            XamlRoot = root,
        };
        if (await _dialogs.ShowAsync(dialog) != ContentDialogResult.Primary)
        {
            return;
        }
        var nickname = string.IsNullOrWhiteSpace(input.Text) ? null : input.Text.Trim();
        var status = await Task.Run(() => SetNicknameKey(App.Identity, keyBytes, nickname));
        if (status != Native.Ok)
        {
            Log.Write("trust", $"set_nickname failed ({status}): {Native.LastError()}");
            return;
        }
        RefreshTrustedDevices(_hostPairingOpen);
        Rebuild();
    }

    private async void RemoveTrustedDevice_Click(object sender, RoutedEventArgs e)
    {
        if (sender is not Button button || button.Tag is not string hex)
        {
            return;
        }
        var item = FindTrustedItem(hex);
        if (item is null)
        {
            return;
        }
        button.IsEnabled = false;
        try
        {
            await RevokeDeviceAsync(item);
        }
        finally
        {
            button.IsEnabled = true;
        }
    }

    private async Task RevokeDeviceAsync(TrustedDeviceItem item)
    {
        if (App.Identity == IntPtr.Zero || !TryParsePublicKey(item.PublicKeyHex, out var keyBytes))
        {
            return;
        }
        if (item.Kind == Native.DeviceKindPersonal)
        {
            var root = await EnsureShownAsync(toFront: false);
            if (root is null)
            {
                return;
            }
            var confirm = new ContentDialog
            {
                Title = Strings.Get("devices.remove"),
                Content = new TextBlock
                {
                    Text = Strings.Format("devices.remove_mine_confirm", item.DisplayName),
                    TextWrapping = TextWrapping.Wrap,
                },
                PrimaryButtonText = Strings.Get("devices.remove"),
                CloseButtonText = Strings.Get("common.cancel"),
                DefaultButton = ContentDialogButton.Close,
                XamlRoot = root,
            };
            if (await _dialogs.ShowAsync(confirm) != ContentDialogResult.Primary)
            {
                return;
            }
        }
        var status = await Task.Run(() => RevokeTrustedKey(App.Identity, keyBytes));
        if (status != Native.Ok)
        {
            Log.Write("trust", $"revoke failed ({status}): {Native.LastError()}");
            TrustedText.Text = Strings.Get("main.remove_failed");
            return;
        }
        _memory.Forget(item.CanonicalName);
        Log.Write("trust", "trusted device revoked");
        RefreshTrustedDevices(_hostPairingOpen);
        Rebuild();
    }

    private bool TryParsePublicKey(string hex, out byte[] keyBytes)
    {
        try
        {
            keyBytes = Convert.FromHexString(hex);
            return keyBytes.Length == 32;
        }
        catch (FormatException ex)
        {
            Log.Write("trust", $"invalid key tag: {ex.Message}");
            keyBytes = [];
            return false;
        }
    }

    private static unsafe int RevokeTrustedKey(IntPtr identity, byte[] publicKey)
    {
        fixed (byte* ptr = publicKey)
        {
            return Native.oyna_identity_revoke(identity, ptr);
        }
    }

    private static unsafe int SetAskEachTimeKey(IntPtr identity, byte[] publicKey, bool ask)
    {
        fixed (byte* ptr = publicKey)
        {
            return Native.oyna_identity_set_ask_each_time(identity, ptr, ask ? (byte)1 : (byte)0);
        }
    }

    private static unsafe int SetPermissionsKey(IntPtr identity, byte[] publicKey, byte bits)
    {
        fixed (byte* ptr = publicKey)
        {
            return Native.oyna_identity_set_permissions(identity, ptr, bits);
        }
    }

    private static unsafe int SetNicknameKey(IntPtr identity, byte[] publicKey, string? nickname)
    {
        fixed (byte* ptr = publicKey)
        {
            return Native.oyna_identity_set_nickname(identity, ptr, nickname);
        }
    }

    /// <summary>
    /// Sends a sleeping device its magic packet, then opens it as soon as it
    /// shows up nearby, giving it 30 seconds.
    /// </summary>
    private async Task WakeDeviceAsync(string canonicalName, TrustedDeviceItem item)
    {
        if (App.Identity == IntPtr.Zero || !TryParsePublicKey(item.PublicKeyHex, out var keyBytes))
        {
            return;
        }
        var status = await Task.Run(() => WakeKey(App.Identity, keyBytes));
        if (status != Native.Ok)
        {
            Log.Write("wake", $"wake failed ({status}): {Native.LastError()}");
            ShowDevicesInfo(
                status == Native.ErrorNotAvailable
                    ? Strings.Format("devices.wake_unknown", item.DisplayName)
                    : Strings.Format("devices.wake_failed", item.DisplayName),
                InfoBarSeverity.Warning);
            return;
        }
        ShowDevicesInfo(Strings.Format("devices.waking", item.DisplayName), InfoBarSeverity.Informational);
        var deadline = DateTime.UtcNow.AddSeconds(30);
        while (DateTime.UtcNow < deadline)
        {
            await Task.Delay(1000);
            var card = FindCard(canonicalName);
            if (card is { IsNearby: true })
            {
                DevicesInfo.IsOpen = false;
                OpenOrAdd(card);
                return;
            }
        }
        ShowDevicesInfo(Strings.Format("devices.wake_timeout", item.DisplayName), InfoBarSeverity.Warning);
    }

    private static unsafe int WakeKey(IntPtr identity, byte[] publicKey)
    {
        fixed (byte* ptr = publicKey)
        {
            return Native.oyna_identity_wake(identity, ptr, out _);
        }
    }

    private static unsafe int PromoteToMineKey(IntPtr identity, byte[] publicKey)
    {
        fixed (byte* ptr = publicKey)
        {
            return Native.oyna_identity_promote_to_mine(identity, ptr);
        }
    }

    // ------------------------------------------------------------------
    // Settings
    // ------------------------------------------------------------------

    private void SaveDeviceName_Click(object sender, RoutedEventArgs e)
    {
        if (App.Identity == IntPtr.Zero)
        {
            return;
        }
        var candidate = DeviceNameBox.Text.Trim();
        if (string.IsNullOrEmpty(candidate))
        {
            DeviceNameStatusText.Text = Strings.Get("onboarding.step.name.required");
            DeviceNameStatusText.Visibility = Visibility.Visible;
            return;
        }
        var res = Native.oyna_identity_set_device_name(App.Identity, candidate);
        if (res != Native.Ok)
        {
            Log.Write("settings", $"set device name failed: {Native.LastError()}");
            DeviceNameStatusText.Text = Strings.Get("onboarding.step.name.failed");
            DeviceNameStatusText.Visibility = Visibility.Visible;
            return;
        }
        App.RefreshDeviceName();
        DeviceNameBox.Text = App.BaseDeviceName;
        Title = string.IsNullOrWhiteSpace(App.InstanceId) ? "Oyna" : $"Oyna ({App.DeviceName})";
        _drops?.Renamed();
        DeviceNameStatusText.Text = Strings.Get("settings.name_saved");
        DeviceNameStatusText.Visibility = Visibility.Visible;
        Log.Write("app", $"device name updated to {App.BaseDeviceName}");
    }

    private void SettingsLanguageCombo_SelectionChanged(object sender, SelectionChangedEventArgs e)
    {
        if (_updatingSettingsCombos)
        {
            return;
        }
        if (SettingsLanguageCombo.SelectedItem is ComboBoxItem item && item.Tag is string lang)
        {
            Strings.Language = lang;
            App.Onboarding.Language = lang;
            App.Onboarding.Save();
            ApplyLocalizedCopy();
            UpdateHomeBanners();
            RefreshTrustedDevices(_hostPairingOpen);
            Rebuild();
        }
    }

    private void ShowTourAgain_Click(object sender, RoutedEventArgs e)
    {
        var tour = new OnboardingWindow(
            App.Onboarding,
            isReplay: true,
            onCompleted: ApplyOnboardingResult);
        tour.Activate();
    }

    private void ShareAtSignInToggle_Toggled(object sender, RoutedEventArgs e)
    {
        if (!string.IsNullOrWhiteSpace(App.InstanceId))
        {
            return;
        }
        _memory.ShareAtSignIn = ShareAtSignInToggle.IsOn;
        if (ShareAtSignInToggle.IsOn && _host != IntPtr.Zero)
        {
            Autostart.Enable();
        }
        else if (!ShareAtSignInToggle.IsOn)
        {
            Autostart.Disable();
        }
    }

    private void DetailsToggle_Toggled(object sender, RoutedEventArgs e)
    {
        _memory.ShowDetails = DetailsToggle.IsOn;
        Rebuild();
    }

    private async void MatchScreenToggle_Toggled(object sender, RoutedEventArgs e)
    {
        if (_matchScreenUpdating)
        {
            return;
        }
        if (MatchScreenToggle.IsOn && !_matchScreen.Confirmed)
        {
            var root = await EnsureShownAsync(toFront: true);
            if (root is null)
            {
                RevertMatchScreenToggle();
                return;
            }
            var sheet = new MatchScreenSheet { XamlRoot = root };
            var answer = await _dialogs.ShowAsync(sheet);
            if (answer != ContentDialogResult.Primary)
            {
                Log.Write("match", "screen matching declined");
                RevertMatchScreenToggle();
                return;
            }
            _matchScreen.Confirmed = true;
        }
        _matchScreen.Enabled = MatchScreenToggle.IsOn;
        _matchScreen.Session = null;
        _matchScreen.Save();
        UpdateMatchScreenText();
    }

    private void RevertMatchScreenToggle()
    {
        _matchScreenUpdating = true;
        MatchScreenToggle.IsOn = false;
        _matchScreenUpdating = false;
        UpdateMatchScreenText();
        UpdateMatchSession();
    }

    private void UpdateMatchScreenText()
    {
        if (Native.oyna_virtual_display_available() == 0)
        {
            MatchScreenToggle.IsEnabled = false;
            MatchScreenText.Text = Strings.Get("main.match_unavailable");
            MatchScreenDetailText.Text =
                Strings.Get("main.match_needs_driver");
            return;
        }
        MatchScreenToggle.IsEnabled = true;
        if (!MatchScreenToggle.IsOn)
        {
            MatchScreenText.Text = Strings.Get("main.match_off");
            MatchScreenDetailText.Text =
                Strings.Get("main.match_off_hint");
            return;
        }
        MatchScreenText.Text = Strings.Get("main.match_on");
        MatchScreenDetailText.Text =
            Strings.Get("main.match_on_hint");
    }

    private void Diagnostics_Click(object sender, RoutedEventArgs e)
    {
        var text = new StringBuilder();
        text.AppendLine($"Oyna {AppVersion()}");
        text.AppendLine($"Windows {Environment.OSVersion.VersionString}");
        text.AppendLine($"ffi ABI {Native.oyna_win_ffi_abi_version()}");
        text.AppendLine($"devices: {_yours.Count} mine, {_saved.Count} saved, {_nearby.Count} nearby, {_found.Count} found");
        if (_host != IntPtr.Zero && Native.oyna_host_status(_host, out var host) == 0)
        {
            text.AppendLine($"sharing: state {host.State}, port {host.Port}, viewers {host.Viewers}, paired {host.Trusted}");
        }
        else
        {
            text.AppendLine("sharing: off");
        }
        text.AppendLine($"logs: {Log.DirectoryPath} (winui.log)");
        try
        {
            if (Log.FilePath.Length > 0 && File.Exists(Log.FilePath))
            {
                var recent = File.ReadLines(Log.FilePath)
                    .Where(line => line.Contains("failed", StringComparison.OrdinalIgnoreCase)
                        || line.Contains("error", StringComparison.OrdinalIgnoreCase)
                        || line.Contains("[WARN]", StringComparison.OrdinalIgnoreCase))
                    .TakeLast(20);
                var errors = string.Join(Environment.NewLine, recent);
                if (errors.Length > 0)
                {
                    text.AppendLine();
                    text.AppendLine("--- recent problems ---");
                    text.AppendLine(errors);
                }
            }
        }
        catch (IOException exception)
        {
            Log.Write("app", $"report could not read the log: {exception.Message}");
        }
        var package = new DataPackage();
        package.SetText(text.ToString());
        Clipboard.SetContent(package);
        Clipboard.Flush();
        ReportText.Text = Strings.Get("main.report_copied");
        ReportText.Visibility = Visibility.Visible;
        Log.Write("app", "report copied");
    }

    private void Connect_Click(object sender, RoutedEventArgs e)
    {
        var address = HostBox.Text.Trim();
        if (address.Length == 0)
        {
            AdvancedStatusText.Text = Strings.Get("main.need_address");
            return;
        }
        var known = FoundAt(address);
        var (host, port) = ParseAddress(address, known?.Value.Port ?? Native.DefaultPort);
        if (known is { } match && match.Value.Security == "legacy")
        {
            AdvancedStatusText.Text = Strings.Format("main.old_version_first", match.Key);
            return;
        }

        var code = PairingCodeBox.Text.Trim();
        var auth = AuthBox.SelectedIndex switch
        {
            1 => Native.AuthPinned,
            2 => Native.AuthOneOff,
            _ => code.Length > 0 ? Native.AuthPinned : Native.AuthDevice,
        };
        if (auth == Native.AuthPinned && code.Length == 0)
        {
            AdvancedStatusText.Text = Strings.Get("main.need_long_code");
            return;
        }
        AdvancedStatusText.Text = string.Empty;
        OpenDevice(string.Empty, host, port, auth, code);
    }

    private void Pair_Click(object sender, RoutedEventArgs e)
    {
        var address = HostBox.Text.Trim();
        if (address.Length == 0)
        {
            AdvancedStatusText.Text = Strings.Get("main.need_address");
            return;
        }
        PairAt(address, text => AdvancedStatusText.Text = text);
    }

    /// Compares codes with the device at this address, then adds it.
    private void PairAt(string address, Action<string> say)
    {
        var known = FoundAt(address);
        var (host, port) = ParseAddress(address, known?.Value.Port ?? Native.DefaultPort);
        _ = AddDeviceAsync(host, port, known?.Key ?? host, (peer, status, downgraded) =>
        {
            var initialName = known?.Key ?? host;
            var name = !string.IsNullOrWhiteSpace(peer)
                ? peer
                : initialName;
            if (status == Native.PairingPairedOnce)
            {
                if (downgraded)
                {
                    say(Strings.Get("pairing.downgraded_once"));
                }
                OpenDevice(name, host, port, Native.AuthDevice, string.Empty);
                return;
            }
            if (!string.Equals(name, initialName, StringComparison.Ordinal))
            {
                _memory.Forget(initialName, host, port);
            }
            _memory.Remember(name, host, port);
            RefreshTrustedDevices(_hostPairingOpen);
            Rebuild();
            say(downgraded
                ? Strings.Get("pairing.downgraded_saved")
                : Strings.Format(
                    status == Native.PairingPairedMine ? "pairing.added_mine" : "pairing.added_saved", name));
            AuthBox.SelectedIndex = 0;
            PairingCodeBox.Text = string.Empty;
        });
    }

    private KeyValuePair<string, Found>? FoundAt(string address)
    {
        var (host, _) = ParseAddress(address, 0);
        foreach (var pair in _found)
        {
            if (string.Equals(pair.Value.Host, host, StringComparison.OrdinalIgnoreCase))
            {
                return pair;
            }
        }
        return null;
    }

    private static (string Host, ushort Port) ParseAddress(string address, ushort fallback)
    {
        var trimmed = address.Trim();
        var colon = trimmed.LastIndexOf(':');
        if (colon > 0 && colon == trimmed.IndexOf(':') &&
            ushort.TryParse(trimmed[(colon + 1)..], out var port) && port != 0)
        {
            return (trimmed[..colon].Trim(), port);
        }
        return (trimmed, fallback);
    }

    private static string AppVersion()
    {
        var assembly = typeof(MainWindow).Assembly;
        return assembly.GetCustomAttribute<AssemblyInformationalVersionAttribute>()?.InformationalVersion
            ?? assembly.GetName().Version?.ToString()
            ?? "unknown";
    }

    // ------------------------------------------------------------------
    // Window lifetime
    // ------------------------------------------------------------------

    private void OnClosing(object sender, Microsoft.UI.Windowing.AppWindowClosingEventArgs args)
    {
        if (_quitting)
        {
            return;
        }
        args.Cancel = true;
        CancelPreconnect();
        AppWindow.Hide();
        StopWatching();
    }

    private void Quit()
    {
        _quitting = true;
        Close();
    }

    private void OnClosed(object sender, WindowEventArgs args)
    {
        CancelPreconnect();
        _marks.Close();
        StopDrop();
        _watchingBanner?.CloseBanner();
        try
        {
            Windows.Networking.Connectivity.NetworkInformation.NetworkStatusChanged -= OnNetworkStatusChanged;
        }
        catch (Exception)
        {
            // Ignore shutdown races during window teardown.
        }
        _scanTimer.Stop();
        _hostTimer.Stop();
        if (_host != IntPtr.Zero)
        {
            Native.oyna_host_stop(_host);
            Native.oyna_host_free(_host);
            _host = IntPtr.Zero;
        }
        var discovery = _discovery;
        _discovery = IntPtr.Zero;
        if (discovery != IntPtr.Zero)
        {
            Native.oyna_discovery_stop(discovery);
        }
        UnregisterHostPrompts();
        if (_self.IsAllocated)
        {
            _self.Free();
        }
        TrayIcon.Uninstall();
        if (App.Identity != IntPtr.Zero)
        {
            Native.oyna_identity_free(App.Identity);
            App.Identity = IntPtr.Zero;
        }
        SingleInstance.Release();
        Log.Write("app", "quit");
        Application.Current.Exit();
    }

    /// <summary>What one discovery answer said about a device.</summary>
    private readonly record struct Found(string Host, ushort Port, string Role, string Security, bool Paired);
}

public sealed record TrustedDeviceItem(
    string CanonicalName,
    string Nickname,
    string DisplayName,
    string Subtitle,
    string PublicKeyHex,
    byte Kind,
    bool AskEachTime,
    byte PermissionsBits,
    ulong LastSeen,
    byte Platform = 0)
{
    public bool ClipboardEnabled => (PermissionsBits & Native.PermClipboard) != 0;

    public bool FilesEnabled => (PermissionsBits & Native.PermFiles) != 0;

    /// <summary>"Rename Kitchen PC", so a screen reader tells the rows apart.</summary>
    public string RenameAccessibleName => Strings.Format("devices.rename_named", DisplayName);

    /// <summary>"Remove Kitchen PC", so a screen reader tells the rows apart.</summary>
    public string RemoveAccessibleName => Strings.Format("devices.remove_named", DisplayName);
}
