using System.Numerics;
using System.Runtime.CompilerServices;
using System.Runtime.InteropServices;
using Microsoft.UI.Windowing;
using Microsoft.UI.Xaml;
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

    private SharingBanner? _banner;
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

    private async Task AddDeviceAsync(string host, ushort port, string name, Action<string, bool> onPaired)
    {
        var root = await EnsureShownAsync(toFront: false);
        if (root is null)
        {
            return;
        }
        var pairing = new ViewerPairing(host, port, name, root, onPaired);
        pairing.Start();
        await _dialogs.ShowAsync(pairing.Sheet);
    }

    /// The new card grows into place (Bloom), or fades in when animations are off.
    private void BloomCard(string name)
    {
        var card = _yours.FirstOrDefault(candidate => candidate.Name == name);
        if (card is null)
        {
            return;
        }
        YoursGrid.UpdateLayout();
        if (YoursGrid.ContainerFromItem(card) is not UIElement container)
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
                    await ShowConsentAsync(id, peer);
                    break;
                case Native.PromptPairing:
                    await ShowHostPairingAsync(id, peer, digits, shapes, colors);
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
    private async Task ShowConsentAsync(uint id, string address)
    {
        var wasVisible = AppWindow.IsVisible;
        var root = await EnsureShownAsync(toFront: true);
        if (root is null || _cancelledPrompts.Remove(id))
        {
            AnswerHostPrompt(id, Native.PromptDeny);
            return;
        }
        // The engine passes no name: consent is only asked of devices this PC
        // has not added (one-off access).
        var sheet = new ConsentSheet(string.Empty, address, _memory.ShowDetails) { XamlRoot = root };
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
        var sheet = new PairingSheet(peer.Length > 0 ? peer : "a new device")
        {
            XamlRoot = root,
            StaysOpenAfterAnswer = false,
        };
        WriteableBitmap? qr = null;
        if (_host != IntPtr.Zero)
        {
            qr = QrCodeRenderer.RenderQrFromHost(_host);
        }
        sheet.ShowCode(peer, digits, shapes, colors, allowTyping: false, qr);
        var dismissed = false;
        sheet.Answered += (choice, _) =>
        {
            var answer = choice switch
            {
                Native.PairAccept => Native.PromptYes,
                Native.PairAcceptOnce => Native.PromptOnce,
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

    // ------------------------------------------------------------------
    // Sharing banner (F10)
    // ------------------------------------------------------------------

    private void UpdateBanner(uint viewers, uint controlling, bool paused)
    {
        if (viewers == 0)
        {
            // Nobody left to keep a frozen picture for: a later viewer starts live.
            if (paused)
            {
                SetPaused(false);
            }
            _banner?.HideBanner();
            return;
        }
        if (_banner is null)
        {
            var banner = new SharingBanner();
            banner.PauseClicked += () => SetPaused(!banner.Paused);
            banner.StopClicked += StopFromBanner;
            _banner = banner;
        }
        _banner.Update(viewers, controlling, paused);
        _banner.ShowAtTop();
    }

    private void SetPaused(bool paused)
    {
        if (_host == IntPtr.Zero)
        {
            return;
        }
        if (Native.oyna_host_set_paused(_host, paused ? 1 : 0) != Native.Ok)
        {
            Log.Write("host", $"pause failed: {Native.LastError()}");
            return;
        }
        Log.Write("host", paused ? "sharing paused" : "sharing resumed");
        RefreshShareStatus();
    }

    /// Stop is never behind a confirmation (F10).
    private void StopFromBanner()
    {
        Log.Write("host", "stopped from the banner");
        if (ShareToggle.IsOn)
        {
            // Toggled runs the normal stop path.
            ShareToggle.IsOn = false;
        }
        else
        {
            _ = StopSharingAsync();
        }
    }
}
