using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Media;

namespace Oyna.WinUI;

/// <summary>
/// "Add a device" (native-experience.md §4): one sheet with a code to scan,
/// what is nearby, helping someone once, and opening by address.
/// </summary>
public sealed partial class MainWindow
{
    /// The open Add sheet. A host prompt closes it, because only one sheet can
    /// show at a time and the prompt is usually the answer to its code.
    private ContentDialog? _addSheet;

    private async void AddDevice_Click(object sender, RoutedEventArgs e)
    {
        var root = await EnsureShownAsync(toFront: false);
        if (root is null || _addSheet is not null)
        {
            return;
        }
        var dialog = new ContentDialog
        {
            Title = Strings.Get("add.title"),
            CloseButtonText = Strings.Get("ui.done"),
            DefaultButton = ContentDialogButton.Close,
            XamlRoot = root,
        };
        _addSheet = dialog;

        // Another sheet can only open after this one has closed.
        Action? next = null;
        void Choose(Action action)
        {
            next = action;
            dialog.Hide();
        }

        var code = new StackPanel { Spacing = 10, HorizontalAlignment = HorizontalAlignment.Center, MinWidth = 220 };
        var codeShown = false;
        void OfferCode()
        {
            codeShown = false;
            code.Children.Clear();
            var sharing = _host != IntPtr.Zero;
            var show = new Button
            {
                Content = Strings.Get(sharing ? "add.show_code" : "tray.share"),
                HorizontalAlignment = HorizontalAlignment.Center,
            };
            AutomationProperties.SetAutomationId(show, "ShowCodeButton");
            show.Click += async (_, _) =>
            {
                show.IsEnabled = false;
                await TurnOnSharingAsync();
                ShowCode();
            };
            code.Children.Add(show);
            if (!sharing)
            {
                code.Children.Add(Caption(Strings.Get("add.share_first")));
            }
        }
        void ShowCode()
        {
            if (_host == IntPtr.Zero || Native.oyna_host_allow_pairing(_host) != Native.Ok ||
                QrCodeRenderer.RenderQrFromHost(_host) is not { } qr)
            {
                OfferCode();
                return;
            }
            RefreshShareStatus();
            var image = new Image { Source = qr, Width = 180, Height = 180, Stretch = Stretch.Uniform };
            AutomationProperties.SetName(image, Strings.Get("add.scan_caption"));
            code.Children.Clear();
            code.Children.Add(new Border
            {
                Background = new SolidColorBrush(Windows.UI.Color.FromArgb(0xFF, 0xFF, 0xFF, 0xFF)),
                CornerRadius = new CornerRadius(12),
                Padding = new Thickness(12),
                HorizontalAlignment = HorizontalAlignment.Center,
                Child = image,
            });
            code.Children.Add(Caption(Strings.Get("add.scan_caption")));
            codeShown = true;
        }

        var nearby = new StackPanel { Spacing = 6 };
        var shownNearby = string.Empty;
        void ListNearby()
        {
            var cards = _nearby.Where(card => !card.IsRoomPanel).ToList();
            var names = string.Join('\n', cards.Select(card => $"{card.Name} {card.Host}"));
            if (nearby.Children.Count > 0 && names == shownNearby)
            {
                return;
            }
            shownNearby = names;
            nearby.Children.Clear();
            foreach (var card in cards)
            {
                nearby.Children.Add(NearbyRow(card, Strings.Get("ui.add"), () => Choose(() => OpenOrAdd(card))));
            }
            if (cards.Count == 0)
            {
                nearby.Children.Add(Caption(Strings.Get("add.nobody")));
            }
        }

        var content = new StackPanel { Spacing = 14, MinWidth = 360 };
        content.Children.Add(code);
        content.Children.Add(SectionHeader(Strings.Get("devices.nearby")));
        content.Children.Add(nearby);
        content.Children.Add(SectionHeader(Strings.Get("add.other_ways")));
        content.Children.Add(WayButton("HelpSomeoneButton", "add.help_once", "add.help_once_detail",
            () => Choose(() => _ = AskAddressAsync(once: true))));
        content.Children.Add(WayButton("OpenByAddressButton", "add.by_address", null,
            () => Choose(() => _ = AskAddressAsync(once: false))));
        dialog.Content = new ScrollViewer { Content = content };

        if (_host != IntPtr.Zero)
        {
            ShowCode();
        }
        else
        {
            OfferCode();
        }
        ListNearby();
        // The code lasts two minutes, and devices come and go meanwhile.
        var tick = new DispatcherTimer { Interval = TimeSpan.FromSeconds(1) };
        tick.Tick += (_, _) =>
        {
            ListNearby();
            if (codeShown && (!_hostPairingOpen || _host == IntPtr.Zero))
            {
                OfferCode();
            }
        };
        tick.Start();
        await _dialogs.ShowAsync(dialog);
        tick.Stop();

        // Still ours: no prompt took over, so nobody is using the code.
        if (ReferenceEquals(_addSheet, dialog))
        {
            _addSheet = null;
            if (codeShown && _host != IntPtr.Zero)
            {
                _ = Native.oyna_host_close_pairing(_host);
                RefreshShareStatus();
            }
        }
        next?.Invoke();
    }

    private async Task TurnOnSharingAsync()
    {
        if (_host != IntPtr.Zero)
        {
            return;
        }
        ShareToggle.IsOn = true;
        // The switch turns itself off again when sharing can't start.
        for (var waited = 0; _host == IntPtr.Zero && ShareToggle.IsOn && waited < 8000; waited += 100)
        {
            await Task.Delay(100);
        }
    }

    /// Opens a device by its address: once and view only, or as one of yours.
    private async Task AskAddressAsync(bool once)
    {
        var root = await EnsureShownAsync(toFront: false);
        if (root is null)
        {
            return;
        }
        var dialog = new ContentDialog
        {
            Title = Strings.Get(once ? "add.help_once" : "add.by_address"),
            PrimaryButtonText = Strings.Get("ui.open"),
            CloseButtonText = Strings.Get("ui.cancel"),
            DefaultButton = ContentDialogButton.Primary,
            IsPrimaryButtonEnabled = false,
            XamlRoot = root,
        };
        Action? next = null;
        var content = new StackPanel { Spacing = 14, MinWidth = 360 };
        if (once)
        {
            content.Children.Add(Caption(Strings.Get("add.help_once_detail")));
            foreach (var card in _nearby.Where(card => !card.IsKnown && !card.NeedsUpdate && !card.IsRoomPanel).ToList())
            {
                content.Children.Add(NearbyRow(card, Strings.Get("ui.open"), () =>
                {
                    next = () => OpenDevice(card.Name, card.Host, card.Port, Native.AuthOneOff, string.Empty);
                    dialog.Hide();
                }));
            }
        }
        var address = new TextBox { Header = Strings.Get("add.address"), PlaceholderText = "192.168.1.10" };
        AutomationProperties.SetAutomationId(address, "AddressBox");
        address.TextChanged += (_, _) => dialog.IsPrimaryButtonEnabled = address.Text.Trim().Length > 0;
        content.Children.Add(address);
        dialog.Content = new ScrollViewer { Content = content };
        if (await _dialogs.ShowAsync(dialog) == ContentDialogResult.Primary)
        {
            OpenAddress(address.Text, once);
        }
        else
        {
            next?.Invoke();
        }
    }

    private void OpenAddress(string address, bool once)
    {
        var known = FoundAt(address);
        var (host, port) = ParseAddress(address, known?.Value.Port ?? Native.DefaultPort);
        if (known is { } match && match.Value.Security == "legacy")
        {
            ShowDevicesInfo(
                $"{match.Key} has an old version of Oyna. Update Oyna there first.",
                InfoBarSeverity.Warning);
            return;
        }
        if (once)
        {
            OpenDevice(string.Empty, host, port, Native.AuthOneOff, string.Empty);
            return;
        }
        var added = _yours.Concat(_saved).FirstOrDefault(card =>
            string.Equals(card.Host, host, StringComparison.OrdinalIgnoreCase));
        if (added is not null)
        {
            OpenDevice(added.Name, host, port, Native.AuthDevice, string.Empty);
            return;
        }
        PairAt(address, text => ShowDevicesInfo(text, InfoBarSeverity.Success));
    }

    // ------------------------------------------------------------------
    // Small pieces the sheets share
    // ------------------------------------------------------------------

    private static TextBlock Caption(string text) => new()
    {
        Text = text,
        TextWrapping = TextWrapping.Wrap,
        Style = (Style)Application.Current.Resources["CaptionTextBlockStyle"],
        Foreground = (Brush)Application.Current.Resources["TextFillColorSecondaryBrush"],
    };

    private static TextBlock SectionHeader(string text)
    {
        var header = new TextBlock
        {
            Text = text,
            Style = (Style)Application.Current.Resources["BodyStrongTextBlockStyle"],
        };
        AutomationProperties.SetHeadingLevel(header, Microsoft.UI.Xaml.Automation.Peers.AutomationHeadingLevel.Level2);
        return header;
    }

    private static Grid NearbyRow(DeviceCard card, string action, Action onClick)
    {
        var row = new Grid { ColumnSpacing = 12 };
        row.ColumnDefinitions.Add(new ColumnDefinition());
        row.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
        row.Children.Add(new TextBlock
        {
            Text = card.Name,
            VerticalAlignment = VerticalAlignment.Center,
            TextTrimming = TextTrimming.CharacterEllipsis,
        });
        var button = new Button { Content = action };
        AutomationProperties.SetName(button, $"{action} {card.Name}");
        button.Click += (_, _) => onClick();
        Grid.SetColumn(button, 1);
        row.Children.Add(button);
        return row;
    }

    private static Button WayButton(string id, string titleKey, string? detailKey, Action onClick)
    {
        var text = new StackPanel { Spacing = 2 };
        text.Children.Add(new TextBlock { Text = Strings.Get(titleKey) });
        if (detailKey is not null)
        {
            text.Children.Add(Caption(Strings.Get(detailKey)));
        }
        var button = new Button
        {
            Content = text,
            HorizontalAlignment = HorizontalAlignment.Stretch,
            HorizontalContentAlignment = HorizontalAlignment.Left,
        };
        AutomationProperties.SetAutomationId(button, id);
        AutomationProperties.SetName(button, Strings.Get(titleKey));
        button.Click += (_, _) => onClick();
        return button;
    }
}
