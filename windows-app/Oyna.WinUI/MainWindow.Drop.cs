using System.Runtime.InteropServices;
using System.Text.Json;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Windows.ApplicationModel.DataTransfer;
using Windows.Storage;
using Windows.Storage.Pickers;

namespace Oyna.WinUI;

/// <summary>
/// Drop on the Devices page and This PC: sending files from a card, taking
/// files dragged onto one, who may send here, and "Show my screen here".
/// </summary>
public sealed partial class MainWindow
{
    private readonly DispatcherTimer _dropTimer = new() { Interval = TimeSpan.FromMilliseconds(400) };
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

    private async void PickDropFolder(object sender, RoutedEventArgs args)
    {
        var picker = new FolderPicker();
        picker.FileTypeFilter.Add("*");
        WinRT.Interop.InitializeWithWindow.Initialize(picker, WinRT.Interop.WindowNative.GetWindowHandle(this));
        var folder = await picker.PickSingleFolderAsync();
        if (folder != null && Path.IsPathFullyQualified(folder.Path) && _drops is { Busy: false } && !_requestPending)
        {
            _memory.DropFolder = folder.Path;
            StopDrop();
            StartDrop();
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

    private const int MostFiles = 256;

    private DropCenter? _drops;
    private CancellationTokenSource? _showingScreen;
    private bool _updatingReceiving;

    private void StartDrop()
    {
        DropDestination.Content = Strings.Get("drop.choose");
        DropPath.Text = _memory.DropFolder;
        _updatingReceiving = true;
        ReceivingCombo.SelectedIndex = _memory.ReceivesFiles ? 0 : 1;
        _updatingReceiving = false;
        _drops = DropCenter.Start(App.Identity, WinRT.Interop.WindowNative.GetWindowHandle(this),
            _memory.ReceivesFiles, _memory.DropFolder);
        if (_drops is null)
        {
            ReceivingPanel.Visibility = Visibility.Collapsed;
            return;
        }
        UpdateClipboardSessions();
        _drops.ReadyChanged += () =>
        {
            _nextScan = 0;
            Rebuild();
        };
        _nextPower = _nextScan = 0;
        _dropTimer.Start();
        PumpDrop();
        _drops.ScreenOpened += (host, port, name) =>
            OpenDevice(name, host, port, Native.AuthDevice, string.Empty);
        _drops.SavedUnseen += () =>
            ShowDevicesInfo(DropCenter.SavedMessage, InfoBarSeverity.Success);
    }

    private void StopDrop()
    {
        _dropTimer.Stop();
        _showingScreen?.Cancel();
        _drops?.Dispose();
        _drops = null;
    }

    private void ReceivingCombo_SelectionChanged(object sender, SelectionChangedEventArgs e)
    {
        if (_updatingReceiving || _drops is null)
        {
            return;
        }
        _memory.ReceivesFiles = ReceivingCombo.SelectedIndex == 0;
        _drops.Receives = _memory.ReceivesFiles;
    }

    // ------------------------------------------------------------------
    // Send files
    // ------------------------------------------------------------------

    private bool CanSendFiles(DeviceCard card) =>
        card.IsKnown && !card.NeedsUpdate && (card.IsNearby || !string.IsNullOrEmpty(card.PublicKeyHex));

    private async Task PickAndSendFilesToCardAsync(DeviceCard card)
    {
        var picker = new FileOpenPicker();
        picker.FileTypeFilter.Add("*");
        WinRT.Interop.InitializeWithWindow.Initialize(picker, WinRT.Interop.WindowNative.GetWindowHandle(this));
        var files = await picker.PickMultipleFilesAsync();
        if (files is not null)
        {
            SendFilesTo(card, PathsOf(files));
        }
    }

    private static List<string> PathsOf(IEnumerable<IStorageItem> items) =>
        items.OfType<StorageFile>().Select(file => file.Path).Where(path => path.Length > 0).Take(MostFiles).ToList();

    /// <summary>
    /// With Drop when the device takes one, or when it isn't here yet: the files
    /// wait until it is. An older Oyna gets them in a session, as before.
    /// </summary>
    private void SendFilesTo(DeviceCard card, List<string> paths)
    {
        if (paths.Count == 0)
        {
            return;
        }
        var ready = _drops?.Find(card.PublicKeyHex);
        if (_drops is not null && !string.IsNullOrEmpty(card.PublicKeyHex) && (ready is not null || !card.IsNearby))
        {
            _ = _drops.Send(paths, card.PublicKeyHex, card.Name);
        }
        else if (card.IsNearby)
        {
            OpenDevice(card.Name, card.Host, card.Port, Native.AuthDevice, string.Empty, paths);
        }
    }

    private void Card_DragOver(object sender, DragEventArgs e)
    {
        if (sender is ContentControl { Content: DeviceCard card } && CanSendFiles(card) &&
            e.DataView.Contains(StandardDataFormats.StorageItems))
        {
            e.AcceptedOperation = DataPackageOperation.Copy;
            e.DragUIOverride.Caption = Strings.Format("drop.send_to", card.Name);
            e.Handled = true;
        }
    }

    private async void Card_Drop(object sender, DragEventArgs e)
    {
        if (sender is ContentControl { Content: DeviceCard card } && CanSendFiles(card))
        {
            e.Handled = true;
            SendFilesTo(card, await DroppedAsync(e));
        }
    }

    /// <summary>Beside the cards: for the nearest device.</summary>
    private void DevicesPlace_DragOver(object sender, DragEventArgs e)
    {
        if (_drops is { Ready.Count: > 0 } && e.DataView.Contains(StandardDataFormats.StorageItems))
        {
            e.AcceptedOperation = DataPackageOperation.Copy;
            e.DragUIOverride.Caption = Strings.Get("devices.send_files").TrimEnd('…', '.');
        }
    }

    private async void DevicesPlace_Drop(object sender, DragEventArgs e)
    {
        var paths = await DroppedAsync(e);
        if (paths.Count > 0)
        {
            _ = _drops?.Send(paths, keyHex: null, name: string.Empty);
        }
    }

    private static async Task<List<string>> DroppedAsync(DragEventArgs e)
    {
        var deferral = e.GetDeferral();
        try
        {
            return PathsOf(await e.DataView.GetStorageItemsAsync());
        }
        catch (Exception error)
        {
            Log.Write("drop", $"what was dragged here can't be read: {error.Message}");
            return [];
        }
        finally
        {
            deferral.Complete();
        }
    }

    // ------------------------------------------------------------------
    // Show my screen here
    // ------------------------------------------------------------------

    /// <summary>
    /// Shows this PC's screen on another device: shares it if it isn't yet, and
    /// asks the person there.
    /// </summary>
    private async Task ShowScreenOnAsync(DeviceCard card)
    {
        if (_drops?.Find(card.PublicKeyHex) is not { } device || _showingScreen is not null)
        {
            return;
        }
        using var stop = new CancellationTokenSource();
        _showingScreen = stop;
        var started = _host == IntPtr.Zero;
        try
        {
            var cancel = new Button { Content = Strings.Get("common.cancel") };
            cancel.Click += (_, _) => stop.Cancel();
            ShowDevicesInfo(
                $"{Strings.Format("show.asking", device.Name)} {Strings.Get("show.asking_detail")}",
                InfoBarSeverity.Informational,
                cancel);
            DropFailure? reason = DropFailure.Unreachable;
            if (await SharedPortAsync(stop.Token) is { } port)
            {
                if (IsHostPaused())
                {
                    ToggleHostPause();
                }
                reason = await _drops.ShowScreenAsync(device, port, stop.Token);
            }
            if (reason is null)
            {
                ShowDevicesInfo(Strings.Format("show.opening", device.Name), InfoBarSeverity.Success);
                return;
            }
            // It was shared only for this.
            if (started && _host != IntPtr.Zero && WatchingText() is null)
            {
                ShareToggle.IsOn = false;
            }
            if (stop.IsCancellationRequested)
            {
                DevicesInfo.IsOpen = false;
            }
            else if (reason == DropFailure.Declined)
            {
                ShowDevicesInfo(Strings.Format("drop.said_no", device.Name), InfoBarSeverity.Informational);
            }
            else
            {
                ShowDevicesInfo(
                    $"{Strings.Format("show.failed", device.Name)}. {Strings.Get("show.failed_detail")}",
                    InfoBarSeverity.Warning);
            }
        }
        catch (Exception error)
        {
            Log.Write("drop", $"this screen was not shown: {error}");
            DevicesInfo.IsOpen = false;
        }
        finally
        {
            _showingScreen = null;
        }
    }

    /// <summary>The port this PC is shared on, once it is; null when it can't be shared.</summary>
    private async Task<ushort?> SharedPortAsync(CancellationToken stop)
    {
        await TurnOnSharingAsync();
        for (var waited = 0; waited < 5000 && _host != IntPtr.Zero && !stop.IsCancellationRequested; waited += 100)
        {
            if (Native.oyna_host_status(_host, out var status) == Native.Ok &&
                status.State == Native.HostRunning && status.Port != 0)
            {
                return status.Port;
            }
            await Task.Delay(100, CancellationToken.None);
        }
        return null;
    }

    // ------------------------------------------------------------------
    // Swiping a card
    // ------------------------------------------------------------------

    /// <summary>The same as in the card's menu: sending to the right; Rename and Remove to the left.</summary>
    private (List<CardAction> Start, List<CardAction> End) SwipeActionsFor(string canonicalName)
    {
        List<CardAction> start = [], end = [];
        // Nothing to swipe to before a device is added.
        if (FindCard(canonicalName) is not { IsKnown: true } card)
        {
            return (start, end);
        }
        if (CanSendFiles(card))
        {
            start.Add(new CardAction(
                "SwipeSendFiles", Strings.Get("devices.send_files"), "\uE724", () => _ = PickAndSendFilesToCardAsync(card)));
        }
        if (_drops?.Find(card.PublicKeyHex) is not null)
        {
            start.Add(new CardAction(
                "SwipeShowScreen", Strings.Get("devices.show_here"), "\uE7F4", () => _ = ShowScreenOnAsync(card)));
        }
        if (FindTrustedItem(card.PublicKeyHex) is { } item)
        {
            end.Add(new CardAction(
                "SwipeRename", Strings.Get("devices.rename"), "\uE8AC", () => _ = EditNicknameAsync(item)));
            end.Add(new CardAction(
                "SwipeRemove", Strings.Get("devices.remove"), "\uE74D", () => _ = RevokeDeviceAsync(item), Removes: true));
        }
        else if (_memory.Contains(card.CanonicalName))
        {
            end.Add(new CardAction(
                "SwipeRemove", Strings.Get("main.remove_from_list"), "\uE74D", () => ForgetCard(card), Removes: true));
        }
        return (start, end);
    }

    private void ForgetCard(DeviceCard card)
    {
        _memory.Forget(card.CanonicalName);
        Rebuild();
    }

    private static SwipeCard? SwipeOf(object? container) =>
        (container as ContentControl)?.ContentTemplateRoot as SwipeCard;
}
