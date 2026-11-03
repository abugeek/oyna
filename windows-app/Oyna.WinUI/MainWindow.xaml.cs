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
    private GCHandle _self;
    private IntPtr _discovery;
    private bool _refreshing;
    private bool _quitting;

    public MainWindow()
    {
        InitializeComponent();
        Title = "Oyna";
        AppWindow.Resize(new SizeInt32(580, 900));
        HostsList.ItemsSource = _hosts;

        _self = GCHandle.Alloc(this);
        _refreshTimer = new DispatcherTimer { Interval = TimeSpan.FromSeconds(25) };
        _refreshTimer.Tick += (_, _) => _ = RefreshHostsAsync();
        AppWindow.Closing += OnClosing;
        Closed += OnClosed;
        RootGrid.Loaded += (_, _) =>
        {
            _refreshTimer.Start();
            _ = RefreshHostsAsync();
        };

        TrayIcon.Install(ShowFromTray, Quit);
        Log.Write("app", "main window created");
    }

    /// Gives each row one spoken label instead of the view-model type name.
    private void HostsList_ContainerContentChanging(
        ListViewBase sender,
        ContainerContentChangingEventArgs args)
    {
        if (!args.InRecycleQueue && args.ItemContainer is ListViewItem row && args.Item is HostItem host)
        {
            AutomationProperties.SetName(row, host.AccessibleName);
        }
    }

    internal void ShowFromTray()
    {
        AppWindow.Show();
        Activate();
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
