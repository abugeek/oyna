using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;

namespace Oyna.WinUI;

public sealed partial class MainWindow
{
    private async void SessionHistory_Click(object sender, RoutedEventArgs e)
    {
        var root = await EnsureShownAsync(toFront: false);
        if (root is null)
        {
            return;
        }
        var sessions = SessionHistoryFile.Load(App.DeviceDirectory);
        UIElement content;
        if (sessions.Count == 0)
        {
            content = new TextBlock
            {
                Text = Strings.Get("history.empty"),
                TextWrapping = TextWrapping.Wrap,
            };
        }
        else
        {
            var list = new StackPanel { Spacing = 10 };
            foreach (var session in sessions)
            {
                var name = string.IsNullOrWhiteSpace(session.Peer) || session.Peer == Strings.Get("history.guest")
                    ? Strings.Get("history.guest")
                    : session.Peer;
                var row = new StackPanel { Spacing = 2 };
                row.Children.Add(new TextBlock { Text = name, Style = (Style)Application.Current.Resources["BodyStrongTextBlockStyle"] });
                row.Children.Add(new TextBlock
                {
                    Text = $"{session.StartedAt.ToLocalTime():g} · {SessionHistoryFile.Detail(session)}",
                    Style = (Style)Application.Current.Resources["CaptionTextBlockStyle"],
                    TextWrapping = TextWrapping.Wrap,
                });
                Microsoft.UI.Xaml.Automation.AutomationProperties.SetName(
                    row, $"{name}, {session.StartedAt.ToLocalTime():g}, {SessionHistoryFile.Detail(session)}");
                list.Children.Add(row);
            }
            content = new ScrollViewer { Content = list, MaxHeight = 420 };
        }
        var dialog = new ContentDialog
        {
            Title = Strings.Get("history.title"),
            Content = content,
            PrimaryButtonText = sessions.Count > 0 ? Strings.Get("history.clear") : "",
            CloseButtonText = Strings.Get("history.close"),
            DefaultButton = ContentDialogButton.Close,
            XamlRoot = root,
        };
        if (await _dialogs.ShowAsync(dialog) != ContentDialogResult.Primary)
        {
            return;
        }
        var confirm = new ContentDialog
        {
            Title = Strings.Get("history.clear_title"),
            Content = new TextBlock { Text = Strings.Get("history.clear_message"), TextWrapping = TextWrapping.Wrap },
            PrimaryButtonText = Strings.Get("history.clear_confirm"),
            CloseButtonText = Strings.Get("history.close"),
            DefaultButton = ContentDialogButton.Close,
            XamlRoot = root,
        };
        if (await _dialogs.ShowAsync(confirm) != ContentDialogResult.Primary)
        {
            return;
        }
        // While sharing, the host owns the file and clears it; otherwise the
        // file is simply removed.
        if (_host != IntPtr.Zero)
        {
            Native.oyna_host_clear_history(_host);
        }
        else
        {
            try
            {
                File.Delete(SessionHistoryFile.PathIn(App.DeviceDirectory));
            }
            catch (Exception ex) when (ex is IOException or UnauthorizedAccessException)
            {
                Log.Write("history", $"could not clear the session list: {ex.Message}");
            }
        }
    }
}
