using System.Numerics;
using System.Runtime.CompilerServices;
using System.Runtime.InteropServices;
using Microsoft.UI.Windowing;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Hosting;
using Microsoft.UI.Xaml.Media.Imaging;
using Windows.UI.ViewManagement;

namespace Oyna.WinUI;

/// <summary>
/// The sheets (native-experience.md §11 item 3): adding a device (F2, both
/// halves), someone asking for this PC (F5), and the sharing banner.
/// </summary>
public sealed partial class MainWindow
{
    private readonly DialogQueue _dialogs = new();
    private readonly TaskCompletionSource _rootLoaded =
        new(TaskCreationOptions.RunContinuationsAsynchronously);

    /// Host prompts on screen or waiting their turn, by engine id: how to close each.
    private readonly Dictionary<uint, Action> _openPrompts = [];

    /// Prompts the engine cancelled before their sheet was created.
    private readonly HashSet<uint> _cancelledPrompts = [];

    private bool _promptsRegistered;

    // ------------------------------------------------------------------
    // Window
    // ------------------------------------------------------------------

    /// Shows the window (it may be in the tray) and waits until sheets can
    /// attach to it. Null while quitting.
    private async Task<XamlRoot?> EnsureShownAsync(bool toFront)
    {
        if (_quitting)
        {
            return null;
        }
        ShowFromTray();
        await _rootLoaded.Task;
        if (toFront)
        {
            if (AppWindow.Presenter is OverlappedPresenter presenter &&
                presenter.State == OverlappedPresenterState.Minimized)
            {
                presenter.Restore();
            }
            var hwnd = WinRT.Interop.WindowNative.GetWindowHandle(this);
            if (!Win32.SetForegroundWindow(hwnd))
            {
                Log.Write("app", "could not bring the window to the front");
            }
        }
        return _quitting ? null : RootGrid.XamlRoot;
    }

    private void SetTopmost(bool topmost)
    {
        if (AppWindow.Presenter is OverlappedPresenter presenter)
        {
            presenter.IsAlwaysOnTop = topmost;
        }
    }

    /// Puts the window back in the tray if a prompt is what opened it.
    private void ReturnToTrayIf(bool wasVisible)
    {
        if (!wasVisible && _openPrompts.Count == 0 && !_quitting)
        {
            AppWindow.Hide();
            StopWatching();
        }
    }

    // ------------------------------------------------------------------
    // F2, this PC's half: add a device
    // ------------------------------------------------------------------

    private async Task AddDeviceAsync(string host, ushort port, string name, Action<string, int, bool> onPaired)
    {
        var root = await EnsureShownAsync(toFront: false);
        if (root is null)
        {
            return;
        }
        var (myCount, softCap) = ReadMyDevicesCountAndCap();
        var pairing = new ViewerPairing(host, port, name, root, myCount, softCap, onPaired);
        pairing.Start();
        await _dialogs.ShowAsync(pairing.Sheet);
    }

    private async Task ShowQuickQrPairAsync()
    {
        var root = await EnsureShownAsync(toFront: false);
        if (root is null)
        {
            return;
        }
        var turnedSharingOn = false;
        if (_host == IntPtr.Zero)
        {
            turnedSharingOn = true;
            ShareToggle.IsOn = true;
            if (_host == IntPtr.Zero && !_shareBusy)
            {
                await StartSharingAsync();
            }
            var waited = 0;
            while (_shareBusy && _host == IntPtr.Zero && waited < 4000)
            {
                await Task.Delay(100);
                waited += 100;
            }
        }
        if (_host == IntPtr.Zero)
        {
            ShowDevicesInfo(Strings.Get("qr.sharing_failed"), InfoBarSeverity.Warning);
            return;
        }
        _ = Native.oyna_host_allow_pairing(_host);
        RefreshShareStatus();
        var qr = QrCodeRenderer.RenderQrFromHost(_host);
        if (qr is null)
        {
            ShowDevicesInfo(Strings.Get("qr.create_failed"), InfoBarSeverity.Warning);
            return;
        }

        var qrImage = new Image
        {
            Source = qr,
            Width = 200,
            Height = 200,
            Stretch = Microsoft.UI.Xaml.Media.Stretch.Uniform,
        };
        Microsoft.UI.Xaml.Automation.AutomationProperties.SetName(qrImage, Strings.Get("main.host_qr_a11y"));

        var qrBorder = new Border
        {
            Background = new Microsoft.UI.Xaml.Media.SolidColorBrush(Windows.UI.Color.FromArgb(0xFF, 0xFF, 0xFF, 0xFF)),
            CornerRadius = new CornerRadius(12),
            Padding = new Thickness(12),
            HorizontalAlignment = HorizontalAlignment.Center,
            Child = qrImage,
        };

        var panel = new StackPanel { Spacing = 14, MaxWidth = 380 };
        panel.Children.Add(qrBorder);
        panel.Children.Add(new TextBlock
        {
            Text = App.DeviceName,
            HorizontalAlignment = HorizontalAlignment.Center,
            Style = (Style)Application.Current.Resources["BodyStrongTextBlockStyle"],
        });
        panel.Children.Add(new TextBlock
        {
            Text = Strings.Get("devices.qr_pair_body"),
            TextWrapping = TextWrapping.Wrap,
            TextAlignment = TextAlignment.Center,
            Foreground = (Microsoft.UI.Xaml.Media.Brush)Application.Current.Resources["TextFillColorSecondaryBrush"],
        });
        // A code needs this PC to be reachable. When showing it turned
        // sharing on, say so instead of changing a setting quietly.
        if (turnedSharingOn)
        {
            panel.Children.Add(new InfoBar
            {
                IsOpen = true,
                IsClosable = false,
                Severity = InfoBarSeverity.Informational,
                Message = Strings.Get("qr.sharing_turned_on"),
            });
        }

        var dialog = new ContentDialog
        {
            Title = Strings.Get("devices.qr_pair_title"),
            Content = panel,
            CloseButtonText = Strings.Get("common.done"),
            // The code lasts two minutes; a fresh one is a click away instead
            // of a dead picture that still looks scannable.
            PrimaryButtonText = Strings.Get("qr.new_code"),
            DefaultButton = ContentDialogButton.Close,
            XamlRoot = root,
        };
        // Not "(_, args)": a lone _ is a named parameter there, so the
        // discard below would assign to it.
        dialog.PrimaryButtonClick += (sender, args) =>
        {
            args.Cancel = true;
            if (_host == IntPtr.Zero)
            {
                return;
            }
            _ = Native.oyna_host_allow_pairing(_host);
            var fresh = QrCodeRenderer.RenderQrFromHost(_host);
            if (fresh is not null)
            {
                qrImage.Source = fresh;
            }
        };
        await _dialogs.ShowAsync(dialog);
    }

    /// The new card grows into place (Bloom), or fades in when animations are off.
    private void BloomCard(string canonicalOrDisplayName)
    {
        GridView? targetGrid = null;
        var card = _yours.FirstOrDefault(candidate =>
            candidate.CanonicalName == canonicalOrDisplayName || candidate.Name == canonicalOrDisplayName);
        if (card is not null)
        {
            targetGrid = YoursGrid;
        }
        else
        {
            card = _saved.FirstOrDefault(candidate =>
                candidate.CanonicalName == canonicalOrDisplayName || candidate.Name == canonicalOrDisplayName);
            if (card is not null)
            {
                targetGrid = SavedGrid;
            }
        }
        if (card is null || targetGrid is null)
        {
            return;
        }
        targetGrid.UpdateLayout();
        if (targetGrid.ContainerFromItem(card) is not UIElement container)
        {
            return;
        }
        var visual = ElementCompositionPreview.GetElementVisual(container);
        var compositor = visual.Compositor;
        if (new UISettings().AnimationsEnabled)
        {
            var size = container.ActualSize;
            visual.CenterPoint = new Vector3(size.X / 2, size.Y / 2, 0);
            var spring = compositor.CreateSpringVector3Animation();
            spring.InitialValue = new Vector3(0.92f, 0.92f, 1f);
            spring.FinalValue = Vector3.One;
            spring.DampingRatio = 0.55f;
            spring.Period = TimeSpan.FromMilliseconds(55);
            visual.StartAnimation("Scale", spring);
        }
        else
        {
            var fade = compositor.CreateScalarKeyFrameAnimation();
            fade.InsertKeyFrame(0f, 0f);
            fade.InsertKeyFrame(1f, 1f);
            fade.Duration = TimeSpan.FromMilliseconds(150);
            visual.StartAnimation("Opacity", fade);
        }
    }

    // ------------------------------------------------------------------
    // Host prompts: consent (F5) and the host's half of F2
    // ------------------------------------------------------------------

    private unsafe void RegisterHostPrompts()
    {
        var onPrompt = (IntPtr)(delegate* unmanaged[Cdecl]<void*, uint, int, byte*, byte*, byte*, byte*, void>)&OnHostPrompt;
        var onCancel = (IntPtr)(delegate* unmanaged[Cdecl]<void*, uint, void>)&OnHostPromptCancel;
        var result = Native.oyna_host_set_prompt_callbacks(onPrompt, onCancel, (void*)GCHandle.ToIntPtr(_self));
        _promptsRegistered = result == Native.Ok;
        if (!_promptsRegistered)
        {
            Log.Write("host", $"prompts stay message boxes: {Native.LastError()}");
        }
    }

    /// Waits for a running callback, so `_self` can be freed afterwards.
    private unsafe void UnregisterHostPrompts()
    {
        if (!_promptsRegistered)
        {
            return;
        }
        _promptsRegistered = false;
        if (Native.oyna_host_set_prompt_callbacks(IntPtr.Zero, IntPtr.Zero, null) != Native.Ok)
        {
            Log.Write("host", $"could not clear the prompt callbacks: {Native.LastError()}");
        }
    }

    [UnmanagedCallersOnly(CallConvs = [typeof(CallConvCdecl)])]
    private static unsafe void OnHostPrompt(
        void* userData,
        uint id,
        int kind,
        byte* peer,
        byte* digits,
        byte* shapes,
        byte* colors)
    {
        if (userData is null || GCHandle.FromIntPtr((IntPtr)userData).Target is not MainWindow window)
        {
            return;
        }
        var peerText = peer is null ? string.Empty : Marshal.PtrToStringUTF8((IntPtr)peer) ?? string.Empty;
        var digitText = digits is null ? string.Empty : Marshal.PtrToStringUTF8((IntPtr)digits) ?? string.Empty;
        var shapeBytes = new byte[4];
        var colorBytes = new byte[4];
        for (var index = 0; index < 4; index++)
        {
            shapeBytes[index] = shapes is null ? (byte)0 : shapes[index];
            colorBytes[index] = colors is null ? (byte)0 : colors[index];
        }
        if (!window.DispatcherQueue.TryEnqueue(
                () => window.ShowHostPrompt(id, kind, peerText, digitText, shapeBytes, colorBytes)))
        {
            // The UI thread is gone: refuse now instead of after the timeout.
            AnswerHostPrompt(id, Native.PromptDeny);
        }
    }

    [UnmanagedCallersOnly(CallConvs = [typeof(CallConvCdecl)])]
    private static unsafe void OnHostPromptCancel(void* userData, uint id)
    {
        if (userData is null || GCHandle.FromIntPtr((IntPtr)userData).Target is not MainWindow window)
        {
            return;
        }
        if (!window.DispatcherQueue.TryEnqueue(() => window.CancelHostPrompt(id)))
        {
            Log.Write("host", $"prompt {id} timed out while the window was closing");
        }
    }

    private static void AnswerHostPrompt(uint id, int answer)
    {
        if (Native.oyna_host_answer_prompt(id, answer) != Native.Ok)
        {
            Log.Write("host", $"prompt {id}: the answer came too late ({Native.LastError()})");
        }
    }

    private void CancelHostPrompt(uint id)
    {
        Log.Write("host", $"prompt {id} timed out");
        if (_openPrompts.TryGetValue(id, out var close))
        {
            close();
        }
        else
        {
            _cancelledPrompts.Add(id);
        }
    }

    private async void ShowHostPrompt(uint id, int kind, string peer, string digits, byte[] shapes, byte[] colors)
    {
        try
        {
            switch (kind)
            {
                case Native.PromptConsent:
                    // ABI 19: `digits` carries the name the visitor gave itself.
                    await ShowConsentAsync(id, peer, digits);
                    break;
                case Native.PromptPairing:
                    await ShowHostPairingAsync(id, peer, digits, shapes, colors);
                    break;
                case Native.PromptRemember:
                    await ShowYesNoPromptAsync(
                        id,
                        Strings.Get("prompt.remember_title"),
                        Strings.Format("prompt.remember_body", DevicePresence.VisitorLabel(peer, digits)),
                        list: null,
                        Strings.Get("prompt.remember_yes"),
                        Strings.Get("prompt.remember_no"));
                    break;
                case Native.PromptFiles:
                    await ShowYesNoPromptAsync(
                        id,
                        Strings.Get("prompt.files_title"),
                        Strings.Format("prompt.files_body", peer),
                        list: digits,
                        Strings.Get("prompt.files_yes"),
                        Strings.Get("prompt.files_no"));
                    break;
                default:
                    Log.Write("host", $"prompt {id}: unknown kind {kind}; refusing");
                    AnswerHostPrompt(id, Native.PromptDeny);
                    break;
            }
        }
        catch (Exception error)
        {
            Log.Write("host", $"prompt {id} failed: {error}");
            AnswerHostPrompt(id, Native.PromptDeny);
        }
    }

    /// F5: a full sheet in front of everything. The engine waits 25 s.
    private async Task ShowConsentAsync(uint id, string address, string claimedName)
    {
        var wasVisible = AppWindow.IsVisible;
        var root = await EnsureShownAsync(toFront: true);
        if (root is null || _cancelledPrompts.Remove(id))
        {
            AnswerHostPrompt(id, Native.PromptDeny);
            return;
        }
        // Consent is only asked of devices this PC has not added (one-off
        // access). Since ABI 19 a visitor may say what it is called; the sheet
        // shows that as its own claim, never as one of this PC's devices.
        var sheet = new ConsentSheet(claimedName, address, _memory.ShowDetails) { XamlRoot = root };
        _openPrompts[id] = sheet.Cancel;
        SetTopmost(true);
        try
        {
            var result = await _dialogs.ShowAsync(sheet, () => !sheet.Cancelled);
            if (sheet.Cancelled)
            {
                return;
            }
            var answer = ConsentSheet.AnswerFor(result);
            Log.Write("host", $"consent {id}: answer {answer}");
            AnswerHostPrompt(id, answer);
        }
        finally
        {
            _openPrompts.Remove(id);
            SetTopmost(false);
            ReturnToTrayIf(wasVisible);
        }
    }

    /// The host's half of F2: another device is adding this PC.
    private async Task ShowHostPairingAsync(uint id, string peer, string digits, byte[] shapes, byte[] colors)
    {
        var wasVisible = AppWindow.IsVisible;
        var root = await EnsureShownAsync(toFront: true);
        if (root is null || _cancelledPrompts.Remove(id))
        {
            AnswerHostPrompt(id, Native.PromptNo);
            return;
        }
        var sheet = new PairingSheet(peer.Length > 0 ? peer : Strings.Get("qr.a_new_device"))
        {
            XamlRoot = root,
            StaysOpenAfterAnswer = false,
        };
        var (myCount, softCap) = ReadMyDevicesCountAndCap();
        sheet.SetMyDevicesInfo(myCount, softCap);
        sheet.ShowCode(peer, digits, shapes, colors, allowTyping: false);
        var dismissed = false;
        sheet.Answered += (choice, _) =>
        {
            var answer = choice switch
            {
                Native.PairAccept => Native.PromptYes,
                Native.PairAcceptOnce => Native.PromptOnce,
                Native.PairAcceptMine => Native.PromptMine,
                _ => Native.PromptNo,
            };
            Log.Write("host", $"pairing {id}: answer {answer}");
            AnswerHostPrompt(id, answer);
        };
        _openPrompts[id] = () =>
        {
            dismissed = true;
            sheet.Dismiss();
        };
        try
        {
            await _dialogs.ShowAsync(sheet, () => !dismissed);
        }
        finally
        {
            _openPrompts.Remove(id);
            ReturnToTrayIf(wasVisible);
        }
    }

    /// Remember a visitor, or receive its files (ABI 17): a sheet in front of
    /// everything with one yes and one no. The engine waits 25 s, and a
    /// sheet closed without a yes counts as no.
    private async Task ShowYesNoPromptAsync(
        uint id,
        string title,
        string body,
        string? list,
        string yes,
        string no)
    {
        var wasVisible = AppWindow.IsVisible;
        var root = await EnsureShownAsync(toFront: true);
        if (root is null || _cancelledPrompts.Remove(id))
        {
            AnswerHostPrompt(id, Native.PromptNo);
            return;
        }
        var panel = new StackPanel { Spacing = 12, MaxWidth = 420 };
        panel.Children.Add(new TextBlock { Text = body, TextWrapping = TextWrapping.Wrap });
        if (!string.IsNullOrWhiteSpace(list))
        {
            panel.Children.Add(new ScrollViewer
            {
                MaxHeight = 220,
                Content = new TextBlock
                {
                    Text = list.TrimEnd(),
                    TextWrapping = TextWrapping.Wrap,
                    IsTextSelectionEnabled = true,
                    FontFamily = new Microsoft.UI.Xaml.Media.FontFamily("Consolas"),
                },
            });
        }
        var cancelled = false;
        var dialog = new ContentDialog
        {
            Title = title,
            Content = panel,
            PrimaryButtonText = yes,
            CloseButtonText = no,
            DefaultButton = ContentDialogButton.Close,
            XamlRoot = root,
        };
        _openPrompts[id] = () =>
        {
            cancelled = true;
            dialog.Hide();
        };
        SetTopmost(true);
        try
        {
            var result = await _dialogs.ShowAsync(dialog, () => !cancelled);
            if (cancelled)
            {
                return;
            }
            var answer = result == ContentDialogResult.Primary ? Native.PromptYes : Native.PromptNo;
            Log.Write("host", $"prompt {id}: answer {answer}");
            AnswerHostPrompt(id, answer);
        }
        finally
        {
            _openPrompts.Remove(id);
            SetTopmost(false);
            ReturnToTrayIf(wasVisible);
        }
    }
}

