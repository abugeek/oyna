using System.Runtime.InteropServices;
using System.Text.Json;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Windows.Storage.Pickers;

namespace Oyna.WinUI;

public sealed partial class MainWindow
{
    private readonly DispatcherTimer _dropTimer = new() { Interval = TimeSpan.FromMilliseconds(400) };
    private readonly Dictionary<ulong, (StackPanel Row, ProgressBar Bar)> _transfers = [];
    private readonly HashSet<string> _dropTargets = new(StringComparer.OrdinalIgnoreCase);
    private readonly Dictionary<string, (string Text, long At)> _battery = new(StringComparer.OrdinalIgnoreCase);

    private string BatteryLabel(string key)
    {
        if (!_battery.TryGetValue(key, out var sample)) return string.Empty;
        long age = (Environment.TickCount64 - sample.At) / 60_000;
        if (age >= 1440) return string.Empty;
        return _dropTargets.Contains(key) && age < 2 ? sample.Text : $"{sample.Text} · ◷ {age}m";
    }

    private readonly Dictionary<string, int> _levels = new(StringComparer.OrdinalIgnoreCase);
    private long _nextScan, _nextPower;

    private void StartDrop()
    {
        if (_dropTimer.IsEnabled) return;
        StartMarks();
        DropEnabled.Header = Strings.Get("drop.receive");
        DropDestination.Content = Strings.Get("drop.choose");
        DropEnabled.IsOn = _memory.DropEnabled;
        if (App.Identity == IntPtr.Zero || Native.oyna_drop_start() != Native.Ok)
        {
            DropEnabled.IsEnabled = DropDestination.IsEnabled = false;
            ShowDevicesInfo(Strings.Get("drop.unavailable"), InfoBarSeverity.Warning);
            return;
        }
        DropEnabled.Toggled += (_, _) =>
        {
            _memory.DropEnabled = DropEnabled.IsOn;
            ConfigureDrop();
        };
        ConfigureDrop();
        _dropTimer.Tick += (_, _) => PumpDrop();
        _dropTimer.Start();
        PumpDrop();
    }

    private void ConfigureDrop()
    {
        DropPath.Text = _memory.DropFolder;
        DropCommand(new { action = "configure", folder = _memory.DropFolder, receive = _memory.DropEnabled });
    }

    private async void PickDropFolder(object sender, RoutedEventArgs args)
    {
        var picker = new FolderPicker();
        picker.FileTypeFilter.Add("*");
        WinRT.Interop.InitializeWithWindow.Initialize(picker, WinRT.Interop.WindowNative.GetWindowHandle(this));
        var folder = await picker.PickSingleFolderAsync();
        if (folder != null && Path.IsPathFullyQualified(folder.Path) && _transfers.Count == 0)
        {
            _memory.DropFolder = folder.Path;
            ConfigureDrop();
        }
    }

    private bool DropCommand(object command)
    {
        if (Native.oyna_drop_command(JsonSerializer.Serialize(command)) == Native.Ok) return true;
        ShowDevicesInfo(Strings.Get("drop.unavailable"), InfoBarSeverity.Warning);
        return false;
    }

    private void PumpDrop()
    {
        var now = Environment.TickCount64;
        if (now >= _nextPower)
        {
            DropCommand(new { action = "power", value = DeviceNameHelper.Battery() });
            _nextPower = now + 60_000;
        }
        if (AppWindow.IsVisible && DevicesPlace.Visibility == Visibility.Visible && now >= _nextScan)
        {
            DropCommand(new { action = "scan" });
            _nextScan = now + 60_000;
        }
        for (var i = 0; i < 32; i++)
        {
            var pointer = Native.oyna_drop_next();
            if (pointer == IntPtr.Zero) break;
            try
            {
                using var doc = JsonDocument.Parse(Marshal.PtrToStringUTF8(pointer)!);
                HandleDrop(doc.RootElement);
            }
            finally { Native.oyna_drop_release(pointer); }
        }
    }

    private void HandleDrop(JsonElement e)
    {
        var id = e.TryGetProperty("id", out var token) ? token.GetUInt64() : 0;
        switch (e.GetProperty("kind").GetString())
        {
            case "action":
                _ = ApproveAction(id, e.GetProperty("name").GetString()!, e.GetProperty("code").GetByte());
                break;
            case "answer":
                _requestPending = false;
                var accepted = e.GetProperty("yes").GetBoolean();
                ShowDevicesInfo(Strings.Get(accepted ? "quick.ok" : "quick.no"),
                    accepted ? InfoBarSeverity.Success : InfoBarSeverity.Warning);
                break;
            case "targets":
                _dropTargets.Clear();
                foreach (var item in e.GetProperty("keys").EnumerateArray()) _dropTargets.Add(item.GetString()!);
                foreach (var key in _battery.Keys.Where(k => !_dropTargets.Contains(k)).ToArray())
                {
                    if (!_myDevices.Any(d => d.PublicKeyHex.Equals(key, StringComparison.OrdinalIgnoreCase)))
                        _battery.Remove(key);
                    _levels.Remove(key);
                }
                Rebuild();
                break;
            case "power":
                UpdateBattery(e.GetProperty("key").GetString()!, e.GetProperty("value"));
                break;
            case "unavailable":
                ShowDevicesInfo(Strings.Get("drop.unavailable"), InfoBarSeverity.Warning);
                break;
            case "decline":
                DropCommand(new { action = "answer", id, yes = false });
                break;
            case "offer":
                AddTransfer(id, e.GetProperty("name").GetString()!);
                if (e.GetProperty("ask").GetBoolean()) _ = AskDropAsync(id, e.Clone());
                break;
            case "progress":
                if (_transfers.TryGetValue(id, out var transfer))
                {
                    transfer.Bar.IsIndeterminate = false;
                    transfer.Bar.Value = 100 * e.GetProperty("bytes").GetDouble() / Math.Max(1, e.GetProperty("total").GetDouble());
                }
                break;
            case "saved":
                EndTransfer(id);
                ShowDevicesInfo(Strings.Format("drop.saved", e.GetProperty("folder").GetString()!), InfoBarSeverity.Success);
                break;
            case "sent":
                EndTransfer(id);
                ShowDevicesInfo(Strings.Get("drop.sent"), InfoBarSeverity.Success);
                break;
            case "ended":
            case "failed":
                if (EndTransfer(id)) ShowDevicesInfo(Strings.Get("drop.failed"), InfoBarSeverity.Warning);
                break;
        }
    }

    private void UpdateBattery(string key, JsonElement reading)
    {
        var device = _myDevices.FirstOrDefault(d => d.PublicKeyHex.Equals(key, StringComparison.OrdinalIgnoreCase));
        if (device == null || !_dropTargets.Contains(key)) return;
        var value = reading.ValueKind == JsonValueKind.Number ? reading.GetInt32() : 255;
        var level = value & 255;
        var state = value >> 8;
        var icon = state switch { 0 => "", 1 or 5 => "🔌", 3 => "⚡", _ => "🔋" };
        if (state == 0) _battery.Remove(key);
        else _battery[key] = (icon + (level <= 100 ? $" {level}%" : ""), Environment.TickCount64);
        if (level <= 100)
        {
            if (state == 2 && level <= 20 && _levels.GetValueOrDefault(key) > 20)
                ShowDevicesInfo(Strings.Format("drop.low", device.DisplayName), InfoBarSeverity.Warning);
            if (level <= 20 || level >= 25 || !_levels.ContainsKey(key)) _levels[key] = level;
        }
        else _levels.Remove(key);
        Rebuild();
    }

    private void SendDrop(DeviceCard card, List<string> paths)
    {
        if (_transfers.ContainsKey(0)) return;
        if (DropCommand(new { action = "send", key = card.PublicKeyHex, paths }))
            AddTransfer(0, card.Name);
    }

    private void AddTransfer(ulong id, string name)
    {
        var bar = new ProgressBar { IsIndeterminate = true, Width = 140 };
        var cancel = new Button { Content = Strings.Get("ui.cancel") };
        cancel.Click += (_, _) => DropCommand(new { action = "cancel", id });
        var row = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 10 };
        row.Children.Add(new TextBlock { Text = name, MaxWidth = 210, TextTrimming = TextTrimming.CharacterEllipsis });
        row.Children.Add(bar);
        row.Children.Add(cancel);
        DropTransfers.Children.Add(row);
        _transfers[id] = (row, bar);
        DropEnabled.IsEnabled = DropDestination.IsEnabled = false;
    }

    private bool EndTransfer(ulong id)
    {
        if (!_transfers.Remove(id, out var transfer)) return false;
        DropTransfers.Children.Remove(transfer.Row);
        DropEnabled.IsEnabled = DropDestination.IsEnabled = _transfers.Count == 0;
        return true;
    }

    private async Task AskDropAsync(ulong id, JsonElement e)
    {
        var root = await EnsureShownAsync(toFront: true);
        if (!_transfers.ContainsKey(id)) return;
        var names = string.Join("\n", e.GetProperty("files").EnumerateArray().Select(f => f.GetString()));
        if (e.GetProperty("count").GetInt32() > 6) names += "\n…";
        if (e.GetProperty("risk").GetBoolean()) names += "\n\n" + Strings.Get("drop.risk");
        var dialog = new ContentDialog
        {
            XamlRoot = root, Title = Strings.Format("drop.offer", e.GetProperty("name").GetString()!),
            Content = names + "\n\n" + _memory.DropFolder,
            PrimaryButtonText = Strings.Get("drop.accept"), CloseButtonText = Strings.Get("ui.cancel"),
            DefaultButton = ContentDialogButton.Close
        };
        var yes = root != null && await _dialogs.ShowAsync(dialog, () => _transfers.ContainsKey(id)) == ContentDialogResult.Primary;
        if (_transfers.ContainsKey(id)) DropCommand(new { action = "answer", id, yes });
    }
}
