using System.Collections.ObjectModel;
using System.Runtime.CompilerServices;
using System.Runtime.InteropServices;
using System.Reflection;
using System.Text;
using Windows.ApplicationModel.DataTransfer;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;
using Windows.Graphics;

namespace Oyna.WinUI;

public sealed partial class MainWindow : Window
{
    private readonly ObservableCollection<HostItem> _hosts = [];
    private readonly DispatcherTimer _refreshTimer;
    private readonly DispatcherTimer _hostTimer;
    private GCHandle _self;
    private IntPtr _discovery;
    private IntPtr _host;
    private bool _refreshing;
    private bool _quitting;
    private bool _shareBusy;
    private uint _lastFilesPending;
    private readonly RoomSettings _roomSettings = RoomSettings.Load();

    public MainWindow()
    {
        InitializeComponent();
        Title = "Oyna";
        AppWindow.Resize(new SizeInt32(580, 900));
        HostsList.ItemsSource = _hosts;

        _self = GCHandle.Alloc(this);
        _refreshTimer = new DispatcherTimer { Interval = TimeSpan.FromSeconds(25) };
        _refreshTimer.Tick += (_, _) => _ = RefreshHostsAsync();
        _hostTimer = new DispatcherTimer { Interval = TimeSpan.FromSeconds(1) };
        _hostTimer.Tick += (_, _) => RefreshShareStatus();
        AppWindow.Closing += OnClosing;
        Closed += OnClosed;
        RootGrid.Loaded += (_, _) =>
        {
            _refreshTimer.Start();
            _ = RefreshHostsAsync();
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

    /// Gives each row one spoken label instead of the view-model type name.
    private void HostsList_ContainerContentChanging(
        ListViewBase sender,
        ContainerContentChangingEventArgs args)
    {
        if (!args.InRecycleQueue && args.ItemContainer is ListViewItem row && args.Item is HostItem host)
        {
            AutomationProperties.SetName(row, host.AccessibleName);
            row.PointerEntered -= HostRow_PointerEntered;
            row.PointerEntered += HostRow_PointerEntered;
            row.PointerExited -= HostRow_PointerExited;
            row.PointerExited += HostRow_PointerExited;
            row.GotFocus -= HostRow_GotFocus;
            row.GotFocus += HostRow_GotFocus;
            row.LostFocus -= HostRow_LostFocus;
            row.LostFocus += HostRow_LostFocus;
        }
    }

    private void HostRow_PointerEntered(object sender, PointerRoutedEventArgs e)
    {
        if (sender is ListViewItem row && row.DataContext is HostItem host)
        {
            TryPreconnect(host);
        }
    }

    private void HostRow_PointerExited(object sender, PointerRoutedEventArgs e)
    {
        CancelPreconnect();
    }

    private void HostRow_GotFocus(object sender, RoutedEventArgs e)
    {
        if (sender is ListViewItem row && row.DataContext is HostItem host)
        {
            TryPreconnect(host);
        }
    }

    private void HostRow_LostFocus(object sender, RoutedEventArgs e)
    {
        CancelPreconnect();
    }

    private void TryPreconnect(HostItem host)
    {
        if (host.LooksInsecure || string.IsNullOrWhiteSpace(host.Address))
        {
            return;
        }
        _preconnectCancelTimer?.Stop();
        // Phase 2 D8: Pre-connect speculative session on hover / focus for trusted devices
        var (h, port) = ParseAddress(host.Address, host.Port);
        var req = new Native.ConnectRequest
        {
            host = Marshal.StringToHGlobalAnsi(h),
            port = port,
            auth = Native.AuthDevice,
            pairing_code = IntPtr.Zero,
            media = Native.TransportUdp,
            width = 2560,
            height = 1440,
            fps = 60,
            bitrate_kbps = 20_000,
            codec = 0,
            codec_mask = Native.CodecMaskAll,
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
            Marshal.FreeHGlobal(req.host);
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

    private async Task RefreshHostsAsync()
    {
        if (_refreshing)
        {
            return;
        }
        _refreshing = true;
        RefreshButton.IsEnabled = false;
        StatusText.Text = "Looking for computers on your network…";
        try
        {
            var previous = _discovery;
            _discovery = IntPtr.Zero;
            if (previous != IntPtr.Zero)
            {
                await Task.Run(() => Native.oyna_discovery_stop(previous));
            }

            _hosts.Clear();
            var handle = StartDiscovery(out var error);
            if (handle == IntPtr.Zero)
            {
                StatusText.Text = $"Could not search the network: {Native.LastError()}";
                Log.Write("discovery", $"start failed ({error}): {Native.LastError()}");
                return;
            }
            _discovery = handle;
            await Task.Delay(TimeSpan.FromSeconds(4));
            StatusText.Text = _hosts.Count == 0
                ? "No computers found. Make sure Oyna is open on the other Mac and both are on the same network."
                : $"{_hosts.Count} computer{(_hosts.Count == 1 ? string.Empty : "s")} found.";
        }
        catch (Exception error)
        {
            StatusText.Text = "The network search failed.";
            Log.Write("discovery", error.ToString());
        }
        finally
        {
            RefreshButton.IsEnabled = true;
            _refreshing = false;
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
        window.DispatcherQueue.TryEnqueue(() => window.AddHost(name, host, port, role, security));
    }

    private void AddHost(string name, string host, ushort port, string role, string security)
    {
        if (string.IsNullOrWhiteSpace(host))
        {
            return;
        }
        var item = _hosts.FirstOrDefault(
            candidate => candidate.Host == host && candidate.Port == port);
        if (item is not null)
        {
            var index = _hosts.IndexOf(item);
            _hosts[index] = new HostItem
            {
                Name = name,
                Host = host,
                Port = port,
                Role = role,
                Security = security,
            };
            return;
        }
        _hosts.Add(new HostItem
        {
            Name = name,
            Host = host,
            Port = port,
            Role = role,
            Security = security,
        });
        if (HostBox.Text.Length == 0 && _hosts.Count == 1)
        {
            HostBox.Text = host;
            HostsList.SelectedIndex = 0;
        }
    }

    private void Refresh_Click(object sender, RoutedEventArgs e)
    {
        _ = RefreshHostsAsync();
    }

    private void HostsList_SelectionChanged(object sender, SelectionChangedEventArgs e)
    {
        if (HostsList.SelectedItem is HostItem item)
        {
            HostBox.Text = item.Host;
        }
    }

    private void HostBox_TextChanged(object sender, TextChangedEventArgs e)
    {
        // Typing an address is the fallback when mDNS is blocked. Do not clear
        // the selection: the user may be editing a host they picked.
    }

    private void Connect_Click(object sender, RoutedEventArgs e)
    {
        var address = HostBox.Text.Trim();
        if (address.Length == 0)
        {
            StatusText.Text = "Enter a computer's address or pick one from the list.";
            return;
        }
        var (host, port) = ParseAddress(address, HostsList.SelectedItem is HostItem picked ? picked.Port : (ushort)5901);

        var selected = HostsList.SelectedItem as HostItem;
        if (selected is not null && selected.LooksInsecure)
        {
            StatusText.Text = "That computer is running an old, insecure version. Update it.";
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
            StatusText.Text = "Paste the pairing code shown in the host's Oyna menu.";
            return;
        }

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

    /// Pilot diagnostics: version, OS, state, log paths and the last few
    /// error lines. Copied to the clipboard; nothing is uploaded.
    private void Diagnostics_Click(object sender, RoutedEventArgs e)
    {
        var text = new StringBuilder();
        var assembly = typeof(MainWindow).Assembly;
        var version = assembly.GetCustomAttribute<AssemblyInformationalVersionAttribute>()
            ?.InformationalVersion ?? assembly.GetName().Version?.ToString() ?? "unknown";
        text.AppendLine($"Oyna {version}");
        text.AppendLine($"Windows {Environment.OSVersion.VersionString}");
        text.AppendLine($"ffi ABI {Native.oyna_win_ffi_abi_version()}");
        text.AppendLine($"status: {StatusText.Text}");
        text.AppendLine($"computers listed: {_hosts.Count}");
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
        catch (IOException)
        {
            // Diagnostics must never be the reason a click fails.
        }
        var package = new DataPackage();
        package.SetText(text.ToString());
        Clipboard.SetContent(package);
        Clipboard.Flush();
        StatusText.Text = "Diagnostics copied to the clipboard.";
        Log.Write("app", "diagnostics copied");
    }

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
        ShareStatusText.Text = "Starting…";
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
                ShareStatusText.Text = $"Could not share this PC: {Native.LastError()}";
                Log.Write("host", $"start failed ({error}): {Native.LastError()}");
                ShareToggle.IsOn = false;
                return;
            }
            _host = handle;
            _hostTimer.Start();
            Autostart.Enable();
            ShareStatusText.Text = "Sharing this PC. Approve each viewer when this PC asks.";
            Log.Write("host", "sharing started");
            RefreshShareStatus();
        }
        catch (Exception exception)
        {
            ShareStatusText.Text = "Could not share this PC.";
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
        Autostart.Disable();
        _hostTimer.Stop();
        var handle = _host;
        _host = IntPtr.Zero;
        AllowPairingButton.IsEnabled = false;
        if (handle == IntPtr.Zero)
        {
            ShareStatusText.Text = "Not sharing.";
            return;
        }
        ShareStatusText.Text = "Stopping…";
        ShareToggle.IsEnabled = false;
        try
        {
            await Task.Run(() =>
            {
                Native.oyna_host_stop(handle);
                Native.oyna_host_free(handle);
            });
            ShareStatusText.Text = "Not sharing.";
            Log.Write("host", "sharing stopped");
        }
        catch (Exception exception)
        {
            ShareStatusText.Text = "The host did not stop cleanly.";
            Log.Write("host", exception.ToString());
        }
        finally
        {
            ShareToggle.IsEnabled = true;
        }
    }

    private unsafe IntPtr StartHost(out int error)
    {
        var config = new HostConfig
        {
            Port = 5901,
            Fps = 60,
            BitrateKbps = 50_000,
            ViewOnly = 0,
            AllowPairing = 0,
            DeviceDir = IntPtr.Zero,
            InstanceName = IntPtr.Zero,
        };
        return Native.oyna_host_start(&config, out error);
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
            var noun = status.FilesPending == 1 ? "file" : "files";
            FilesReceivedText.Text = $"Received {status.FilesPending} {noun} from a viewer. Saved in Downloads\\Oyna.";
            FilesReceivedPanel.Visibility = Visibility.Visible;
            Log.Write("host", $"received {status.FilesPending} files");
        }
        switch (status.State)
        {
            case Native.HostRunning:
                var viewers = status.Viewers == 1 ? "1 viewer" : $"{status.Viewers} viewers";
                var trusted = status.Trusted == 1 ? "1 trusted device" : $"{status.Trusted} trusted devices";
                var pairing = status.PairingOpen != 0
                    ? " A new device can pair for two minutes."
                    : string.Empty;
                ShareStatusText.Text = $"Sharing this PC on port {status.Port}. {viewers}. {trusted}.{pairing}";
                AllowPairingButton.IsEnabled = status.PairingOpen == 0;
                break;
            case Native.HostFailed:
                ShareStatusText.Text = $"Sharing stopped: {ReadHostError()}";
                AllowPairingButton.IsEnabled = false;
                break;
            case Native.HostStopping:
                ShareStatusText.Text = "Stopping…";
                AllowPairingButton.IsEnabled = false;
                break;
            default:
                ShareStatusText.Text = "Not sharing.";
                AllowPairingButton.IsEnabled = false;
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

    private void DismissFiles_Click(object sender, RoutedEventArgs e)
    {
        FilesReceivedPanel.Visibility = Visibility.Collapsed;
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
            ShareStatusText.Text = "Turn sharing on first.";
            return;
        }
        if (Native.oyna_host_allow_pairing(_host) == Native.Ok)
        {
            ShareStatusText.Text = "A new device can pair for two minutes. Start the comparison on the other computer.";
            AllowPairingButton.IsEnabled = false;
            Log.Write("host", "pairing offer opened");
        }
        else
        {
            ShareStatusText.Text = $"Could not open pairing: {Native.LastError()}";
        }
    }

    private void Pair_Click(object sender, RoutedEventArgs e)
    {
        var address = HostBox.Text.Trim();
        if (address.Length == 0)
        {
            StatusText.Text = "Pick a computer or type its address first.";
            return;
        }
        var (host, port) = ParseAddress(address, HostsList.SelectedItem is HostItem picked ? picked.Port : (ushort)5901);
        var window = new PairingWindow(host, port, paired =>
        {
            StatusText.Text = $"Paired with {paired}. Choose it and connect.";
            AuthBox.SelectedIndex = 0;
            PairingCodeBox.Text = string.Empty;
        });
        window.Activate();
        window.Start();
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

    private void OnClosing(object sender, Microsoft.UI.Windowing.AppWindowClosingEventArgs args)
    {
        if (_quitting)
        {
            return;
        }
        args.Cancel = true;
        AppWindow.Hide();
    }

    private void Quit()
    {
        _quitting = true;
        Close();
    }

    private void OnClosed(object sender, WindowEventArgs args)
    {
        _refreshTimer.Stop();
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
}
