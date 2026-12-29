using Microsoft.UI.Xaml.Controls;
using System.Diagnostics;
using System.Runtime.InteropServices;
using Windows.Media.Control;

namespace Oyna.WinUI;

public sealed partial class MainWindow
{
    private bool _requestPending;
    private readonly DesktopMarks _marks = new();

    private void StartMarks()
    {
        if (ushort.TryParse(Environment.GetEnvironmentVariable("OYNA_WATCH_HOST_PORT"), out var port) && port >= 1024)
        {
            BrowserWatch.Content = Strings.Get("watch.browser");
            BrowserWatch.Visibility = Microsoft.UI.Xaml.Visibility.Visible;
            BrowserWatch.Click += async (_, _) =>
            {
                try { await Windows.System.Launcher.LaunchUriAsync(new Uri($"http://127.0.0.1:{port}/")); }
                catch (Exception error) { Log.Write("browser-watch", error.GetType().Name); }
            };
        }
        MarksEnabled.Header = Strings.Get("quick.marks");
        MarksEnabled.IsOn = _memory.MarksEnabled;
        _marks.Enable(MarksEnabled.IsOn);
        MarksEnabled.Toggled += (_, _) =>
        {
            _memory.MarksEnabled = MarksEnabled.IsOn;
            _marks.Enable(MarksEnabled.IsOn);
        };
    }

    private void AddQuickActions(MenuFlyout menu, TrustedDeviceItem peer)
    {
        var shared = new MenuFlyoutItem { Text = Strings.Get("sharebox.shared") };
        shared.Click += async (_, _) => await ShowShared(peer);
        menu.Items.Add(shared);
        var quick = new MenuFlyoutSubItem { Text = Strings.Get("quick.quick"), IsEnabled = !_requestPending };
        for (byte i = 1; i <= 12; i++)
        {
            if (!(peer.Platform switch
            {
                1 => i <= 11,
                2 => i is >= 2 and <= 11,
                3 => i == 12,
                4 => i <= 8 || i == 12,
                _ => false
            })) continue;
            byte code = i;
            var item = new MenuFlyoutItem { Text = Strings.Get($"quick.a{code}") };
            item.Click += async (_, _) =>
            {
                if (_requestPending || !await ConfirmAction(peer.DisplayName, code, false) || _requestPending) return;
                _requestPending = DropCommand(new { action = "request", key = peer.PublicKeyHex, code });
            };
            quick.Items.Add(item);
        }
        if (quick.Items.Count > 0) menu.Items.Add(quick);
    }

    private async Task<bool> ConfirmAction(string name, byte code, bool incoming)
    {
        var root = await EnsureShownAsync(toFront: true);
        if (root == null) return false;
        var dialog = new ContentDialog
        {
            XamlRoot = root, Title = Strings.Format(incoming ? "quick.from" : "quick.target", name),
            Content = Strings.Get($"quick.a{code}") + (code is >= 9 and <= 11 ? "\n" + Strings.Get("quick.risk") : ""),
            PrimaryButtonText = Strings.Get(incoming ? "quick.accept" : "quick.request"),
            CloseButtonText = Strings.Get("ui.cancel"), DefaultButton = ContentDialogButton.Close
        };
        var end = Environment.TickCount64 + 44000;
        var result = await _dialogs.ShowAsync(dialog, () => Environment.TickCount64 < end);
        return result == ContentDialogResult.Primary && Environment.TickCount64 < end;
    }

    private async Task ApproveAction(ulong id, string name, byte code)
    {
        bool yes = false;
        try
        {
            if (code is >= 1 and <= 11 && await ConfirmAction(name, code, true) && Native.oyna_drop_claim(id) != 0)
                yes = await PerformAction(code);
        }
        catch (Exception error) { Log.Write("actions", error.GetType().Name); }
        finally { DropCommand(new { action = "answer", id, yes }); }
    }

    [DllImport("user32.dll")] private static extern bool LockWorkStation();
    [DllImport("powrprof.dll")] private static extern byte SetSuspendState(byte hibernate, byte force, byte disableWake);

    private static async Task<bool> PerformAction(byte code)
    {
        switch (code)
        {
            case 1: return LockWorkStation();
            case >= 2 and <= 6: return await Task.Run(() => Native.oyna_output_preset(code) != 0);
            case 7:
            case 8:
                var media = (await GlobalSystemMediaTransportControlsSessionManager.RequestAsync()).GetCurrentSession();
                if (media == null) return false;
                return code == 7 ? await media.TryPlayAsync() : await media.TryPauseAsync();
            case 9: return SetSuspendState(0, 0, 0) != 0;
            case 10:
            case 11:
                using (var process = Process.Start(new ProcessStartInfo(Path.Combine(Environment.SystemDirectory, "shutdown.exe"))
                    { UseShellExecute = false, CreateNoWindow = true, ArgumentList = { code == 10 ? "/r" : "/s", "/t", "0" } }))
                {
                    if (process == null) return false;
                    await process.WaitForExitAsync();
                    return process.ExitCode == 0;
                }
            default: return false;
        }
    }
}
