using System.Collections.ObjectModel;
using System.Reflection;
using System.Runtime.CompilerServices;
using System.Runtime.InteropServices;
using System.Text;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;
using Windows.ApplicationModel.DataTransfer;
using Windows.Graphics;

namespace Oyna.WinUI;

/// <summary>
/// Devices and This PC, plus Settings (native-experience.md §4). Sessions
/// open in their own <see cref="SessionWindow"/>; adding a device opens a
/// <see cref="PairingSheet"/> (MainWindow.Sheets.cs).
/// </summary>
public sealed partial class MainWindow : Window
{
    /// A device missing from this many scans in a row leaves Nearby. One
    /// missed mDNS answer should not make a card blink.
    private const int MissedScansBeforeGone = 2;

    private readonly ObservableCollection<DeviceCard> _yours = [];
    private readonly ObservableCollection<DeviceCard> _nearby = [];
    private readonly ObservableCollection<TrustedDeviceItem> _trustedDevices = [];
    private readonly Dictionary<string, Found> _found = new(StringComparer.Ordinal);
    private readonly Dictionary<string, int> _missedScans = new(StringComparer.Ordinal);
    private readonly HashSet<string> _seenThisScan = new(StringComparer.Ordinal);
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
    private bool _hostPairingOpen;
    /// Pads refused as of the last status read, so the driver prompt fires once
    /// per refusal rather than on every tick (Phase 3 plan 04 M4).
    private uint _lastPadsRefused;
    private string? _driverNote;
    /// Whether the driver prompt has been shown this run. One ask, not a nag.
    private bool _driverPromptShown;
    private readonly RoomSettings _roomSettings = RoomSettings.Load(App.DataDirectory);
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
        Title = string.IsNullOrWhiteSpace(App.InstanceId) ? "Oyna" : $"Oyna ({App.DeviceName})";
        WindowIcon.Apply(AppWindow);
        AppWindow.Resize(new SizeInt32(960, 680));
        YoursGrid.ItemsSource = _yours;
        NearbyGrid.ItemsSource = _nearby;
        TrustedDevicesList.ItemsSource = _trustedDevices;

        DeviceNameText.Text = App.DeviceName;
        VersionText.Text = $"Oyna {AppVersion()}";
        DetailsToggle.IsOn = _memory.ShowDetails;
        _matchScreenUpdating = true;
        MatchScreenToggle.IsOn = _matchScreen.IsOn;
        _matchScreenUpdating = false;
        UpdateMatchScreenText();
        UpdateMatchSession();
        Nav.SelectedItem = DevicesNav;
        ShowPlace(DevicesNav);
        Rebuild();
        RefreshTrustedDevices();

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
            StartWatching();
        };

        TrayIcon.Install(
            ShowFromTray,
            Quit,
            ToggleHostPause,
            PromptCastToRoom,
            IsHostPaused,
            () => _roomSettings.RoomName);
        Log.Write("app", "main window created");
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

    private void PromptCastToRoom()
    {
        if (!string.IsNullOrWhiteSpace(_roomSettings.RoomAddress))
        {
            // Phase 2 D3: One-click recast to remembered room from system tray.
            _ = CastToRememberedRoomAsync();
            return;
        }
        ShowFromTray();
    }

    private async Task CastToRememberedRoomAsync()
    {
        if (_host == IntPtr.Zero)
        {
            ShareToggle.IsOn = true;
            await StartSharingAsync();
        }
        if (_host != IntPtr.Zero && !string.IsNullOrWhiteSpace(_roomSettings.RoomAddress))
        {
            var res = Native.oyna_host_cast_to(_host, _roomSettings.RoomAddress);
            if (res == Native.Ok)
            {
                Log.Write("cast", $"one-click recast to {_roomSettings.RoomName} ({_roomSettings.RoomAddress}) started");
            }
            else
            {
                Log.Write("cast", $"recast failed: {Native.LastError()}");
                ShowFromTray();
            }
        }
    }

    internal void CastToRoom(string roomName, string targetAddress)
    {
        _roomSettings.RoomName = roomName;
        _roomSettings.RoomAddress = targetAddress;
        _roomSettings.Save();
        _ = CastToRememberedRoomAsync();
    }

    private async void CastToRoom_Click(object sender, RoutedEventArgs e)
    {
        var input = new TextBox
        {
            PlaceholderText = "192.168.1.50:5901",
            Text = _roomSettings.RoomAddress ?? "192.168.1.50:5901"
        };
        var nameInput = new TextBox
        {
            PlaceholderText = "Room 204",
            Text = _roomSettings.RoomName ?? "Room 204"
        };
        var panel = new StackPanel { Spacing = 8 };
        panel.Children.Add(new TextBlock { Text = "Room Name:" });
        panel.Children.Add(nameInput);
        panel.Children.Add(new TextBlock { Text = "Panel Address (IP:Port):" });
        panel.Children.Add(input);

        var dialog = new ContentDialog
        {
            Title = "Cast to Room",
            PrimaryButtonText = "Cast",
            CloseButtonText = "Cancel",
            DefaultButton = ContentDialogButton.Primary,
            Content = panel,
            XamlRoot = Content.XamlRoot
        };

        if (await dialog.ShowAsync() == ContentDialogResult.Primary)
        {
            var addr = input.Text.Trim();
            if (!addr.Contains(':'))
            {
                addr += ":5901";
            }
            var name = string.IsNullOrWhiteSpace(nameInput.Text) ? "Room" : nameInput.Text.Trim();
            CastToRoom(name, addr);
        }
    }

    private void RecastAccelerator_Invoked(
        Microsoft.UI.Xaml.Input.KeyboardAccelerator sender,
        Microsoft.UI.Xaml.Input.KeyboardAcceleratorInvokedEventArgs args)
    {
        args.Handled = true;
        // Phase 2 D3: Keyboard shortcut recasts immediately to the remembered room.
        PromptCastToRoom();
    }

    private DispatcherTimer? _preconnectCancelTimer;

    private void HostRow_PointerEntered(object sender, Microsoft.UI.Xaml.Input.PointerRoutedEventArgs e)
    {
        if (sender is ListViewItem row && row.DataContext is DeviceCard host)
        {
            TryPreconnect(host);
        }
    }

    private void HostRow_PointerExited(object sender, Microsoft.UI.Xaml.Input.PointerRoutedEventArgs e)
    {
        CancelPreconnect();
    }

    private void HostRow_GotFocus(object sender, RoutedEventArgs e)
    {
        if (sender is ListViewItem row && row.DataContext is DeviceCard host)
        {
            TryPreconnect(host);
        }
    }

    private void HostRow_LostFocus(object sender, RoutedEventArgs e)
    {
        CancelPreconnect();
    }

    private void TryPreconnect(DeviceCard host)
    {
        if (!host.IsKnown || host.NeedsUpdate || string.IsNullOrWhiteSpace(host.Host))
        {
            return;
        }
        _preconnectCancelTimer?.Stop();
        // Phase 2 D8: Pre-connect speculative session on hover / focus for trusted devices
        var h = host.Host;
        var port = host.Port;
        var hostPtr = NativeStrings.Utf8(h);
        var req = new ConnectRequest
        {
            Host = hostPtr,
            PairingCode = IntPtr.Zero,
            Port = port,
            Width = 2560,
            Height = 1440,
            Fps = 60,
            BitrateKbps = 20_000,
            Auth = Native.AuthDevice,
            Quality = 0,
            Transport = Native.TransportUdp,
            Codec = 0,
            CodecMask = Native.CodecMaskAll,
        };
        try
        {
            var res = Native.oyna_session_pre_connect(in req, App.Identity);
            if (res == 1)
            {
                Log.Write("preconnect", $"pre-connecting to {host.Name} ({h}:{port})");
                // Pre-connect session auto-drops after 3 s if user doesn't click
                _preconnectCancelTimer ??= new DispatcherTimer { Interval = TimeSpan.FromSeconds(3) };
                _preconnectCancelTimer.Tick += (_, _) =>
                {
                    _preconnectCancelTimer.Stop();
                    Native.oyna_session_cancel_pre_connect();
                };
                _preconnectCancelTimer.Start();
            }
        }
        finally
        {
            Marshal.FreeHGlobal(req.Host);
        }
    }

    private void CancelPreconnect()
    {
        _preconnectCancelTimer?.Stop();
        Native.oyna_session_cancel_pre_connect();
    }

    internal void ShowFromTray()
    {
        AppWindow.Show();
        Activate();
        StartWatching();
    }

    /// <summary>
    /// Resumes sharing after sign-in. The autostart Run entry starts Oyna
    /// hidden, then this takes the normal toggle path so the status text,
    /// error handling and autostart bookkeeping stay in one place.
    /// </summary>
    internal void StartSharingOnLaunch()
    {
        if (_host != IntPtr.Zero)
        {
            return;
        }
        ShareToggle.IsOn = true;
        if (_host == IntPtr.Zero && !_shareBusy)
        {
            // The toggle was already on, so Toggled did not run.
            _ = StartSharingAsync();
        }
    }

    // ------------------------------------------------------------------
    // Places
    // ------------------------------------------------------------------

    private void Nav_SelectionChanged(NavigationView sender, NavigationViewSelectionChangedEventArgs args)
    {
        ShowPlace(args.SelectedItem as NavigationViewItem);
    }

    /// "Help someone": pick a nearby device that is not yours and ask for
    /// one-time, view-only access. With nothing nearby, offer the address form.
    private void HelpSomeone_Click(object sender, RoutedEventArgs e)
    {
        var menu = new MenuFlyout();
        foreach (var card in _nearby.Where(card => !card.IsKnown && !card.NeedsUpdate).ToList())
        {
            var item = new MenuFlyoutItem { Text = card.Name };
            item.Click += (_, _) => OpenDevice(card.Name, card.Host, card.Port, Native.AuthOneOff, string.Empty);
            menu.Items.Add(item);
        }
        if (menu.Items.Count == 0)
        {
            menu.Items.Add(new MenuFlyoutItem { Text = "No one nearby yet", IsEnabled = false });
        }
        menu.Items.Add(new MenuFlyoutSeparator());
        var byAddress = new MenuFlyoutItem { Text = "Someone else…" };
        byAddress.Click += (_, _) => ShowAddressForm(oneTimeHelp: true);
        menu.Items.Add(byAddress);
        menu.ShowAt((FrameworkElement)sender);
    }

    private void OpenByAddress_Click(object sender, RoutedEventArgs e) => ShowAddressForm(oneTimeHelp: false);

    /// Takes the person to the address form and fills in how they want to open it.
    private void ShowAddressForm(bool oneTimeHelp)
    {
        Nav.SelectedItem = SettingsNav;
        ShowPlace(SettingsNav);
        AdvancedPanel.IsExpanded = true;
        AuthBox.SelectedIndex = oneTimeHelp ? 2 : 0;
        HostBox.Focus(FocusState.Programmatic);
    }

    private void ShowPlace(NavigationViewItem? item)
    {
        var place = item ?? DevicesNav;
        DevicesPlace.Visibility = place == DevicesNav ? Visibility.Visible : Visibility.Collapsed;
        ThisPcPlace.Visibility = place == ThisPcNav ? Visibility.Visible : Visibility.Collapsed;
        SettingsPlace.Visibility = place == SettingsNav ? Visibility.Visible : Visibility.Collapsed;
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
            var handle = StartDiscovery(out var error);
            if (handle == IntPtr.Zero)
            {
                LookingText.Text = "Oyna can't look for devices on this network right now.";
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
            LookingText.Text = "Watching for devices";
            Rebuild();
        }
        catch (Exception error)
        {
            LookingText.Text = "Oyna can't look for devices on this network right now.";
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
        var mergedPaired = paired;
        // The same device can answer on IPv4 and IPv6; keep the IPv4 address
        // when both arrive in one scan.
        if (_seenThisScan.Contains(key) &&
            _found.TryGetValue(key, out var earlier))
        {
            mergedPaired = paired || earlier.Paired;
            if (!earlier.Host.Contains(':') && host.Contains(':'))
            {
                if (mergedPaired != earlier.Paired)
                {
                    _found[key] = earlier with { Paired = mergedPaired };
                    Rebuild();
                }
                return;
            }
        }
        _seenThisScan.Add(key);
        _missedScans.Remove(key);
        _found[key] = new Found(host, port, role, security, mergedPaired);
        if (mergedPaired && !string.IsNullOrWhiteSpace(name) && !DeviceMemory.IsTemporaryNeutralName(key))
        {
            _memory.ReplaceNeutralEndpoint(key, host, port);
        }
        else
        {
            _memory.UpdateAddress(key, host, port);
        }
        Rebuild();
    }

    /// <summary>Recomputes both card lists from what was found and what you added.</summary>
    private void Rebuild()
    {
        var details = _memory.ShowDetails;
        var yours = new List<DeviceCard>();
        var matchedKeys = new HashSet<string>(StringComparer.Ordinal);
        foreach (var device in _memory.Devices)
        {
            if (_found.TryGetValue(device.Name, out var found))
            {
                matchedKeys.Add(device.Name);
                yours.Add(new DeviceCard
                {
                    Name = device.Name,
                    Host = found.Host,
                    Port = found.Port,
                    Role = found.Role,
                    Security = found.Security,
                    IsKnown = true,
                    Paired = found.Paired,
                    IsNearby = true,
                    ShowDetails = details,
                });
            }
            else
            {
                var endpointMatch = _found.FirstOrDefault(pair =>
                    !_memory.Contains(pair.Key) &&
                    !matchedKeys.Contains(pair.Key) &&
                    string.Equals(pair.Value.Host, device.Host, StringComparison.OrdinalIgnoreCase) &&
                    pair.Value.Port == device.Port);
                if (!string.IsNullOrEmpty(endpointMatch.Key))
                {
                    matchedKeys.Add(endpointMatch.Key);
                    yours.Add(new DeviceCard
                    {
                        Name = device.Name,
                        Host = endpointMatch.Value.Host,
                        Port = endpointMatch.Value.Port,
                        Role = endpointMatch.Value.Role,
                        Security = endpointMatch.Value.Security,
                        IsKnown = true,
                        Paired = endpointMatch.Value.Paired,
                        IsNearby = true,
                        ShowDetails = details,
                    });
                }
                else
                {
                    yours.Add(new DeviceCard
                    {
                        Name = device.Name,
                        Host = device.Host,
                        Port = device.Port,
                        IsKnown = true,
                        Paired = false,
                        IsNearby = false,
                        ShowDetails = details,
                    });
                }
            }
        }
        var nearby = new List<DeviceCard>();
        foreach (var pair in _found)
        {
            if (matchedKeys.Contains(pair.Key))
            {
                continue;
            }
            if (pair.Value.Paired)
            {
                yours.Add(new DeviceCard
                {
                    Name = pair.Key,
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

        var byName = StringComparer.CurrentCultureIgnoreCase;
        yours.Sort((left, right) => byName.Compare(left.Name, right.Name));
        nearby.Sort((left, right) => byName.Compare(left.Name, right.Name));
        Sync(_yours, yours);
        Sync(_nearby, nearby);

        YoursSection.Visibility = _yours.Count > 0 ? Visibility.Visible : Visibility.Collapsed;
        NearbySection.Visibility = _nearby.Count > 0 ? Visibility.Visible : Visibility.Collapsed;
        EmptyPanel.Visibility = _yours.Count == 0 && _nearby.Count == 0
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
                if (list[probe].Name == wanted.Name)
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

    private DeviceCard? FindCard(string name) =>
        _yours.FirstOrDefault(card => card.Name == name) ??
        _nearby.FirstOrDefault(card => card.Name == name);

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
        args.ItemContainer.ContextFlyout = BuildCardMenu(card.Name);
        // Phase 2 D8: warm a connection while the pointer or focus rests on a
        // device of yours, so opening it is near-instant.
        var row = args.ItemContainer;
        row.PointerEntered -= HostRow_PointerEntered;
        row.PointerEntered += HostRow_PointerEntered;
        row.PointerExited -= HostRow_PointerExited;
        row.PointerExited += HostRow_PointerExited;
        row.GotFocus -= HostRow_GotFocus;
        row.GotFocus += HostRow_GotFocus;
        row.LostFocus -= HostRow_LostFocus;
        row.LostFocus += HostRow_LostFocus;
    }

    private MenuFlyout BuildCardMenu(string name)
    {
        var menu = new MenuFlyout();
        menu.Opening += (_, _) =>
        {
            menu.Items.Clear();
            var card = FindCard(name);
            if (card is null)
            {
                return;
            }
            var primary = new MenuFlyoutItem
            {
                Text = card.IsRoomPanel
                    ? "Cast to room"
                    : card.IsKnown ? "Open" : "Add…"
            };
            primary.Click += (_, _) => OpenOrAdd(card);
            menu.Items.Add(primary);
            if (!card.IsKnown && !card.IsRoomPanel && !card.NeedsUpdate)
            {
                var help = new MenuFlyoutItem { Text = "Help someone (view only)" };
                help.Click += (_, _) => OpenDevice(card.Name, card.Host, card.Port, Native.AuthOneOff, string.Empty);
                menu.Items.Add(help);
            }
            if (card.IsKnown && _memory.Contains(card.Name))
            {
                menu.Items.Add(new MenuFlyoutSeparator());
                var forget = new MenuFlyoutItem { Text = "Remove from this list" };
                forget.Click += (_, _) =>
                {
                    _memory.Forget(card.Name);
                    Rebuild();
                };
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
        if (e.ClickedItem is DeviceCard card)
        {
            OpenOrAdd(card);
        }
    }

    /// One primary action per card: cast to room panel, open one of yours, or add one nearby.
    private void OpenOrAdd(DeviceCard card)
    {
        if (card.NeedsUpdate)
        {
            ShowDevicesInfo(
                $"{card.Name} has an old version of Oyna. Update Oyna there, then open it again.",
                InfoBarSeverity.Warning);
            return;
        }
        if (card.IsRoomPanel)
        {
            var target = card.Host.Contains(':')
                ? $"[{card.Host}]:{card.Port}"
                : $"{card.Host}:{card.Port}";
            CastToRoom(card.Name, target);
            ShowDevicesInfo($"Casting this PC to {card.Name}.", InfoBarSeverity.Success);
            return;
        }
        if (card.IsKnown)
        {
            OpenDevice(card.Name, card.Host, card.Port, Native.AuthDevice, string.Empty);
            return;
        }
        var name = card.Name;
        var host = card.Host;
        var port = card.Port;
        _ = AddDeviceAsync(host, port, name, (peerName, once) =>
        {
            var rememberedName = string.IsNullOrWhiteSpace(peerName) ? name : peerName;
            if (once)
            {
                // Just this once: open it now, keep nothing.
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
            Rebuild();
            RefreshTrustedDevices(_hostPairingOpen);
            BloomCard(rememberedName);
            ShowDevicesInfo($"{rememberedName} is added. Click it to open it.", InfoBarSeverity.Success);
        });
    }

    private void OpenDevice(string name, string host, ushort port, int auth, string code)
    {
        var (codec, codecMask) = CodecBox.SelectedIndex switch
        {
            1 => (Native.CodecH264, (byte)0),
            2 => (Native.CodecHevc, (byte)0),
            3 => (Native.CodecAv1, (byte)0),
            _ => ((byte)0, Native.CodecMaskAll),
        };
        var options = new SessionOptions
        {
            Host = host,
            Port = port,
            DisplayName = name,
            Auth = auth,
            PairingCode = auth == Native.AuthPinned ? code : string.Empty,
            Width = 2560,
            Height = 1440,
            Fps = 60,
            BitrateKbps = 20_000,
            Codec = codec,
            CodecMask = codecMask,
        };
        var window = new SessionWindow(options);
        window.Activate();
        window.Start();
    }

    private void ShowDevicesInfo(string message, InfoBarSeverity severity)
    {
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
                await StartSharingAsync();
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

    private async Task StartSharingAsync()
    {
        if (_host != IntPtr.Zero)
        {
            return;
        }
        ShareStatusText.Text = "Turning on…";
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
                ShareStatusText.Text = "Couldn't turn on sharing. Try again, or send a report from Settings.";
                Log.Write("host", $"start failed ({error}): {Native.LastError()}");
                ShareToggle.IsOn = false;
                return;
            }
            _host = handle;
            _lastHostState = -1;
            _hostTimer.Start();
            if (string.IsNullOrWhiteSpace(App.InstanceId))
            {
                Autostart.Enable();
            }
            Log.Write("host", "sharing started");
            UpdateMatchSession();
            RefreshShareStatus();
        }
        catch (Exception exception)
        {
            ShareStatusText.Text = "Couldn't turn on sharing. Try again, or send a report from Settings.";
            Log.Write("host", exception.ToString());
            ShareToggle.IsOn = false;
        }
        finally
        {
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
        var handle = _host;
        _host = IntPtr.Zero;
        ShowSharingOff();
        if (handle == IntPtr.Zero)
        {
            return;
        }
        ShareStatusText.Text = "Turning off…";
        ShareToggle.IsEnabled = false;
        try
        {
            await Task.Run(() =>
            {
                Native.oyna_host_stop(handle);
                Native.oyna_host_free(handle);
            });
            ShowSharingOff();
            Log.Write("host", "sharing stopped");
        }
        catch (Exception exception)
        {
            ShareStatusText.Text = "Sharing didn't stop cleanly. Quit Oyna from the tray to be sure.";
            Log.Write("host", exception.ToString());
        }
        finally
        {
            ShareToggle.IsEnabled = true;
        }
    }

    /// <summary>
    /// The per-session override (Phase 3 plan 11 M2).
    /// </summary>
    /// <remarks>
    /// The host reads this when sharing starts, so it is a choice for the next
    /// session rather than a live switch. It is cleared when sharing stops, so
    /// the next session follows the persistent setting again — which is what
    /// "per session" means, and why the card says so.
    /// </remarks>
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

    /// <summary>
    /// What the per-session switch will do, and whether it can be changed now.
    /// </summary>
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
                ? "On for this session. This PC's own screen goes dark while someone is watching."
                : "Off for this session. This PC's own screen is used as it is.";
            return;
        }
        MatchSessionText.Text = _matchScreen.IsOn
            ? "On for the next session. This PC's own screen will go dark while someone is watching."
            : "Off for the next session. This PC's own screen is used as it is.";
    }

    private void ShowSharingOff()
    {
        // A session ended, so the per-session choice goes with it.
        if (_matchScreen.Session is not null)
        {
            _matchScreen.Session = null;
            _matchScreen.Save();
        }
        UpdateMatchSession();
        ShareStatusText.Text = "Off. Your other devices can't see this PC.";
        _hostPairingOpen = false;
        RefreshTrustedDevices(pairingOpen: false);
        AllowPairingButton.IsEnabled = false;
        WatchingBadge.Visibility = Visibility.Collapsed;
        UpdateHostQr(pairingOpen: false);
        UpdateBanner(0, 0, paused: false);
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

    /// Offers the controller driver the first time a viewer's pad is refused
    /// because it is missing (Phase 3 plan 04 M4).
    ///
    /// The trigger is the refusal, not the driver state: a person who never
    /// uses a controller is never asked, and a person who does is asked at the
    /// moment it matters. A probe that failed is not offered an install — the
    /// driver may well be there — so that case only logs.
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
            // Non-intrusive, and shown on every refusal; the dialog below asks
            // only once.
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

    /// Shows the driver's state on the This PC card: a green check and the
    /// version when ready, an install button when missing.
    private void ShowControllerDriverStatus(int driver)
    {
        switch (driver)
        {
            case ControllerDriver.Ready:
                var version = ReadControllerDriverDetail();
                ControllerDriverText.Text = string.IsNullOrWhiteSpace(version)
                    ? "ViGEmBus is installed."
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
                    ?? "Not installed. Controllers from your other devices won't show up in games.";
                ControllerDriverIcon.Foreground = (Microsoft.UI.Xaml.Media.Brush)Application.Current.Resources["SystemFillColorCautionBrush"];
                ControllerDriverIcon.Glyph = "";
                ControllerDriverIcon.Visibility = Visibility.Visible;
                InstallControllerDriverButton.Visibility = Visibility.Visible;
                break;
            default:
                ControllerDriverText.Text = "Couldn't check the controller driver. Details are in the log.";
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
                _driverNote = "Couldn't start the installer. Get ViGEmBus from github.com/ViGEm/ViGEmBus/releases.";
            }
            else if (!bundled)
            {
                _driverNote = "This build doesn't include the driver. Download and run the ViGEmBus installer from the page that just opened, then come back.";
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
            Title = "Controllers need a small driver",
            Content = new TextBlock
            {
                Text = "Oyna shows your controllers to games through ViGEmBus, a free "
                    + "open-source driver. Install it now? Windows will ask for permission "
                    + "once, and controllers work from then on.",
                TextWrapping = TextWrapping.Wrap,
            },
            PrimaryButtonText = "Install",
            CloseButtonText = "Not now",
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

    /// The driver's version when ready, or why the probe failed.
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
        return System.Text.Encoding.UTF8.GetString(buffer, 0, end < 0 ? buffer.Length : end);
    }

    private void RefreshShareStatus()
    {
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
                ? "1 file from your devices is in Downloads\\Oyna."
                : $"{status.FilesPending} files from your devices are in Downloads\\Oyna.";
            FilesInfo.IsOpen = true;
            Log.Write("host", $"received {status.FilesPending} files");
        }
        MaybeOfferControllerDriver(status);
        var stateChanged = status.State != _lastHostState;
        _lastHostState = status.State;
        switch (status.State)
        {
            case Native.HostRunning:
                ShareStatusText.Text = status.Viewers switch
                {
                    _ when status.Paused != 0 => "Paused. Your devices keep the last picture until you resume.",
                    0 => "On. This PC asks you before anyone sees it.",
                    1 => "On. 1 device is watching now.",
                    _ => $"On. {status.Viewers} devices are watching now.",
                };
                UpdateBanner(status.Viewers, status.Controlling, status.Paused != 0);
                WatchingBadge.Value = (int)Math.Min(status.Viewers, 99);
                WatchingBadge.Visibility = status.Viewers > 0 ? Visibility.Visible : Visibility.Collapsed;
                _hostPairingOpen = status.PairingOpen != 0;
                if ((int)status.Trusted != _lastTrustedCount)
                {
                    RefreshTrustedDevices(_hostPairingOpen);
                }
                else
                {
                    TrustedText.Text = FormatTrustedText(_trustedDevices.Count, _hostPairingOpen);
                }
                AllowPairingButton.IsEnabled = status.PairingOpen == 0;
                UpdateHostQr(status.PairingOpen != 0);
                break;
            case Native.HostFailed:
                ShareStatusText.Text = "Sharing stopped. Turn it on again, or send a report from Settings.";
                AllowPairingButton.IsEnabled = false;
                WatchingBadge.Visibility = Visibility.Collapsed;
                UpdateHostQr(pairingOpen: false);
                UpdateBanner(0, 0, paused: false);
                if (stateChanged)
                {
                    Log.Write("host", $"sharing failed: {ReadHostError()}");
                }
                break;
            case Native.HostStopping:
                ShareStatusText.Text = "Turning off…";
                AllowPairingButton.IsEnabled = false;
                WatchingBadge.Visibility = Visibility.Collapsed;
                UpdateHostQr(pairingOpen: false);
                UpdateBanner(0, 0, paused: false);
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

    private void ShowFiles_Click(object sender, RoutedEventArgs e)
    {
        var folder = Path.Combine(
            Environment.GetFolderPath(Environment.SpecialFolder.UserProfile),
            "Downloads",
            "Oyna");
        try
        {
            System.Diagnostics.Process.Start(new System.Diagnostics.ProcessStartInfo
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
            TrustedText.Text = "Turn on sharing first.";
            return;
        }
        if (Native.oyna_host_allow_pairing(_host) == Native.Ok)
        {
            TrustedText.Text = "A new device can be added for two minutes. Scan the QR code with your phone or pick this PC on the other device.";
            AllowPairingButton.IsEnabled = false;
            UpdateHostQr(pairingOpen: true);
            Log.Write("host", "pairing offer opened");
        }
        else
        {
            TrustedText.Text = "Couldn't allow a new device. Try again.";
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
            0 => "No devices added yet.",
            1 => "1 device can open this PC without asking.",
            _ => $"{count} devices can open this PC without asking.",
        };
        return pairingOpen
            ? $"{baseText} A new device can be added for two minutes."
            : baseText;
    }

    private unsafe void RefreshTrustedDevices(bool pairingOpen = false)
    {
        var items = new List<TrustedDeviceItem>();
        if (App.Identity != IntPtr.Zero &&
            Native.oyna_identity_trusted_count(App.Identity, out var count) == Native.Ok)
        {
            var nameBuf = stackalloc byte[256];
            var keyBuf = stackalloc byte[32];
            for (uint index = 0; index < count; index++)
            {
                if (Native.oyna_identity_trusted_get(
                        App.Identity,
                        index,
                        nameBuf,
                        256,
                        out _,
                        out var control,
                        keyBuf) == Native.Ok)
                {
                    var deviceName = Marshal.PtrToStringUTF8((IntPtr)nameBuf) ?? string.Empty;
                    var keyBytes = new byte[32];
                    new ReadOnlySpan<byte>(keyBuf, 32).CopyTo(keyBytes);
                    items.Add(new TrustedDeviceItem(
                        string.IsNullOrWhiteSpace(deviceName) ? "Unnamed device" : deviceName,
                        control != 0 ? "Can view and control" : "View only",
                        Convert.ToHexString(keyBytes)));
                }
            }
        }
        _trustedDevices.Clear();
        foreach (var item in items)
        {
            _trustedDevices.Add(item);
        }
        _lastTrustedCount = items.Count;
        TrustedDevicesList.Visibility = items.Count > 0 ? Visibility.Visible : Visibility.Collapsed;
        TrustedText.Text = FormatTrustedText(items.Count, pairingOpen);
    }

    private async void RemoveTrustedDevice_Click(object sender, RoutedEventArgs e)
    {
        if (sender is not Button button || button.Tag is not string hex || App.Identity == IntPtr.Zero)
        {
            return;
        }
        byte[] keyBytes;
        try
        {
            keyBytes = Convert.FromHexString(hex);
        }
        catch (FormatException ex)
        {
            Log.Write("trust", $"invalid key tag for revoke: {ex.Message}");
            return;
        }
        if (keyBytes.Length != 32)
        {
            return;
        }
        button.IsEnabled = false;
        try
        {
            var status = await Task.Run(() => RevokeTrustedKey(App.Identity, keyBytes));
            if (status != Native.Ok)
            {
                Log.Write("trust", $"revoke failed ({status}): {Native.LastError()}");
                TrustedText.Text = "Couldn't remove that device. Try again.";
                return;
            }
            Log.Write("trust", "trusted device revoked");
            RefreshTrustedDevices(_hostPairingOpen);
            Rebuild();
        }
        finally
        {
            button.IsEnabled = true;
        }
    }

    private static unsafe int RevokeTrustedKey(IntPtr identity, byte[] publicKey)
    {
        fixed (byte* ptr = publicKey)
        {
            return Native.oyna_identity_revoke(identity, ptr);
        }
    }

    // ------------------------------------------------------------------
    // Settings
    // ------------------------------------------------------------------

    private void DetailsToggle_Toggled(object sender, RoutedEventArgs e)
    {
        _memory.ShowDetails = DetailsToggle.IsOn;
        Rebuild();
    }

    /// <summary>
    /// The persistent "Match this screen" setting (Phase 3 plan 11 M2).
    /// </summary>
    /// <remarks>
    /// Turning it on does not blank anything by itself: the host decides per
    /// session, and only when the viewer's screen is faster than this PC's. The
    /// first session that would blank the screen asks first.
    /// </remarks>
    private async void MatchScreenToggle_Toggled(object sender, RoutedEventArgs e)
    {
        if (_matchScreenUpdating)
        {
            return;
        }
        if (MatchScreenToggle.IsOn && !_matchScreen.Confirmed)
        {
            // Told before it happens, and asked once. Declining puts the switch
            // back rather than leaving it on and doing nothing.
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
        // A person who just chose is not a person who has not chosen, so the
        // per-session override from an earlier session no longer applies.
        _matchScreen.Session = null;
        _matchScreen.Save();
        UpdateMatchScreenText();
    }

    /// <summary>Puts the switch back without looking like a person's click.</summary>
    private void RevertMatchScreenToggle()
    {
        _matchScreenUpdating = true;
        MatchScreenToggle.IsOn = false;
        _matchScreenUpdating = false;
        UpdateMatchScreenText();
        UpdateMatchSession();
    }

    /// <summary>
    /// What the switch will do, in the person's words, including why it cannot
    /// do it when the driver is missing.
    /// </summary>
    private void UpdateMatchScreenText()
    {
        if (Native.oyna_virtual_display_available() == 0)
        {
            // The plan's failure mode: the option is hidden rather than offered
            // and failing, and the card says why.
            MatchScreenToggle.IsEnabled = false;
            MatchScreenText.Text = "Not available yet.";
            MatchScreenDetailText.Text =
                "This needs the Oyna virtual display driver, which isn't installed on this PC.";
            return;
        }
        MatchScreenToggle.IsEnabled = true;
        if (!MatchScreenToggle.IsOn)
        {
            MatchScreenText.Text = "Off. This PC's own screen is used as it is.";
            MatchScreenDetailText.Text =
                "Turn this on to use a display shaped like the viewer's when theirs is faster than this PC's.";
            return;
        }
        MatchScreenText.Text = "On. Used when the other device's screen is faster than this PC's.";
        MatchScreenDetailText.Text =
            "Oyna adds a display shaped like the viewer's and uses only that one, so the game is on the screen being sent. This PC's own screen goes dark until the session ends, then comes back.";
    }

    /// Pilot report: version, OS, state, log paths and the last few error
    /// lines. Copied to the clipboard; nothing is uploaded.
    private void Diagnostics_Click(object sender, RoutedEventArgs e)
    {
        var text = new StringBuilder();
        text.AppendLine($"Oyna {AppVersion()}");
        text.AppendLine($"Windows {Environment.OSVersion.VersionString}");
        text.AppendLine($"ffi ABI {Native.oyna_win_ffi_abi_version()}");
        text.AppendLine($"devices: {_yours.Count} yours, {_nearby.Count} nearby, {_found.Count} found");
        if (_host != IntPtr.Zero && Native.oyna_host_status(_host, out var host) == 0)
        {
            text.AppendLine($"sharing: state {host.State}, port {host.Port}, viewers {host.Viewers}, trusted {host.Trusted}");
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
            // The report must never be the reason a click fails.
            Log.Write("app", $"report could not read the log: {exception.Message}");
        }
        var package = new DataPackage();
        package.SetText(text.ToString());
        Clipboard.SetContent(package);
        Clipboard.Flush();
        ReportText.Text = "Report copied. Paste it into an email or chat.";
        ReportText.Visibility = Visibility.Visible;
        Log.Write("app", "report copied");
    }

    /// Settings → Advanced → Open: a device discovery cannot see.
    private void Connect_Click(object sender, RoutedEventArgs e)
    {
        var address = HostBox.Text.Trim();
        if (address.Length == 0)
        {
            AdvancedStatusText.Text = "Enter the other device's address first.";
            return;
        }
        var known = FoundAt(address);
        var (host, port) = ParseAddress(address, known?.Value.Port ?? 5901);
        if (known is { } match && match.Value.Security == "legacy")
        {
            AdvancedStatusText.Text = $"{match.Key} has an old version of Oyna. Update Oyna there first.";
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
            AdvancedStatusText.Text = "Enter the long code shown on the other device.";
            return;
        }
        AdvancedStatusText.Text = string.Empty;
        // No display name: the developer path titles the session with the
        // address, which connect-rig.ps1 looks for.
        OpenDevice(string.Empty, host, port, auth, code);
    }

    /// Settings → Advanced → Add: compare codes with a device by address.
    private void Pair_Click(object sender, RoutedEventArgs e)
    {
        var address = HostBox.Text.Trim();
        if (address.Length == 0)
        {
            AdvancedStatusText.Text = "Enter the other device's address first.";
            return;
        }
        var known = FoundAt(address);
        var (host, port) = ParseAddress(address, known?.Value.Port ?? 5901);
        _ = AddDeviceAsync(host, port, known?.Key ?? host, (peer, once) =>
        {
            var initialName = known?.Key ?? host;
            var name = !string.IsNullOrWhiteSpace(peer)
                ? peer
                : initialName;
            if (once)
            {
                OpenDevice(name, host, port, Native.AuthDevice, string.Empty);
                return;
            }
            if (!string.Equals(name, initialName, StringComparison.Ordinal))
            {
                _memory.Forget(initialName, host, port);
            }
            _memory.Remember(name, host, port);
            Rebuild();
            RefreshTrustedDevices(_hostPairingOpen);
            AdvancedStatusText.Text = $"{name} is added. It is on the Devices page.";
            AuthBox.SelectedIndex = 0;
            PairingCodeBox.Text = string.Empty;
        });
    }

    /// The device discovery found at this address, if any.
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

    /// <summary>Accept <c>host:port</c> as well as a bare host.</summary>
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
        _scanTimer.Stop();
        _hostTimer.Stop();
        if (_host != IntPtr.Zero)
        {
            // The process is ending; this is the last chance to release the
            // capture session and the engine thread.
            Native.oyna_host_stop(_host);
            Native.oyna_host_free(_host);
            _host = IntPtr.Zero;
        }
        var discovery = _discovery;
        _discovery = IntPtr.Zero;
        if (discovery != IntPtr.Zero)
        {
            // Join the scan before freeing `_self`: its callback reads the
            // handle, and a scan runs for at most the discovery window.
            Native.oyna_discovery_stop(discovery);
        }
        // Prompts and the banner both reach back into this window.
        UnregisterHostPrompts();
        _banner?.CloseBanner();
        _banner = null;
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

public sealed record TrustedDeviceItem(string Name, string PermissionLabel, string PublicKeyHex);
