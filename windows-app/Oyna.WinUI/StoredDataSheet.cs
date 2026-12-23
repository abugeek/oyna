using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Windows.Security.Credentials.UI;

namespace Oyna.WinUI;

/// <summary>Settings, Privacy: what Oyna stores, and forgetting all of it.</summary>
public sealed partial class MainWindow
{
    private async void StoredData_Click(object sender, RoutedEventArgs e)
    {
        var root = await EnsureShownAsync(toFront: false);
        if (root is null)
        {
            return;
        }
        var list = new StackPanel { Spacing = 14 };
        foreach (var item in StoredData.Items(App.DataDirectory, App.LogDirectory))
        {
            var row = new StackPanel { Spacing = 2 };
            row.Children.Add(new TextBlock
            {
                Text = $"{Strings.Get($"stored.{item.Key}")} · {Math.Max(item.Bytes / 1024.0, 0.1):0.#} KB",
                TextWrapping = TextWrapping.Wrap,
                Style = (Style)Application.Current.Resources["BodyStrongTextBlockStyle"],
            });
            row.Children.Add(Caption(Strings.Get($"stored.{item.Key}_detail")));
            list.Children.Add(row);
        }
        list.Children.Add(Caption(Strings.Get("stored.subtitle")));
        await _dialogs.ShowAsync(new ContentDialog
        {
            Title = Strings.Get("stored.title"),
            Content = new ScrollViewer { Content = list },
            CloseButtonText = Strings.Get("ui.done"),
            DefaultButton = ContentDialogButton.Close,
            XamlRoot = root,
        });
    }

    private async void ForgetEverything_Click(object sender, RoutedEventArgs e)
    {
        var root = await EnsureShownAsync(toFront: false);
        if (root is null)
        {
            return;
        }
        var answer = await _dialogs.ShowAsync(new ContentDialog
        {
            Title = Strings.Get("stored.forget_title"),
            Content = new TextBlock { Text = Strings.Get("stored.forget_message"), TextWrapping = TextWrapping.Wrap },
            PrimaryButtonText = Strings.Get("stored.forget_confirm"),
            CloseButtonText = Strings.Get("ui.cancel"),
            DefaultButton = ContentDialogButton.Close,
            XamlRoot = root,
        });
        if (answer != ContentDialogResult.Primary || !await UnlockAsync())
        {
            return;
        }
        // Everything that could write a file again has to stop first.
        foreach (var session in _openSessions.Values.ToList())
        {
            session.Close();
        }
        StopWatching();
        await StopSharingAsync();
        Log.Stop();
        var left = StoredData.Erase(App.DataDirectory, App.OldDeviceDirectory, App.LogDirectory);
        var done = left.Count == 0;
        await _dialogs.ShowAsync(new ContentDialog
        {
            Title = Strings.Get(done ? "stored.forgotten_title" : "stored.partial"),
            Content = new TextBlock
            {
                Text = done ? Strings.Get("stored.forgotten_message") : string.Join(Environment.NewLine, left),
                TextWrapping = TextWrapping.Wrap,
            },
            CloseButtonText = Strings.Get("ui.done"),
            DefaultButton = ContentDialogButton.Close,
            XamlRoot = root,
        });
        if (done)
        {
            Quit();
        }
    }

    /// Windows Hello, so a PC left open can't be wiped by whoever sits down at
    /// it. A PC without Hello has nobody to ask; the question before is all,
    /// as when a device is added or removed.
    private async Task<bool> UnlockAsync()
    {
        try
        {
            var hello = await UserConsentVerifier.CheckAvailabilityAsync();
            if (hello is UserConsentVerifierAvailability.DeviceNotPresent
                or UserConsentVerifierAvailability.NotConfiguredForUser
                or UserConsentVerifierAvailability.DisabledByPolicy)
            {
                return true;
            }
            var result = await UserConsentVerifierInterop.RequestVerificationForWindowAsync(
                WinRT.Interop.WindowNative.GetWindowHandle(this),
                Strings.Get("stored.unlock_reason"));
            return result == UserConsentVerificationResult.Verified;
        }
        catch (Exception error)
        {
            Log.Write("app", $"Windows Hello could not ask: {error.Message}");
            return false;
        }
    }
}
