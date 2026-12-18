using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;

namespace Oyna.WinUI;

/// <summary>
/// The consent sheet (F5). "Allow Control Too" appears only after ten
/// seconds, so a person being talked through it on the phone has time to
/// read the warning first.
/// </summary>
public sealed partial class ConsentSheet : ContentDialog
{
    private static readonly TimeSpan ControlDelay = TimeSpan.FromSeconds(10);

    private readonly DispatcherTimer _controlTimer;

    /// <param name="claimedName">
    /// The name an unknown device gave for itself, or empty. Nothing checked it,
    /// so the title quotes it and says the device is not one of yours.
    /// </param>
    /// <param name="address">
    /// Shown with Settings → Show technical details, and always beside a claimed
    /// name, so two devices with the same name can be told apart.
    /// </param>
    internal ConsentSheet(string claimedName, string address, bool showDetails)
    {
        InitializeComponent();
        var named = !string.IsNullOrWhiteSpace(claimedName);
        Title = named
            ? Strings.Format("consent.claimed_wants_to_see", claimedName.Trim())
            : Strings.Get("consent.unknown_wants_to_see");
        if ((showDetails || named) && address.Length > 0)
        {
            AddressText.Text = address;
            AddressText.Visibility = Visibility.Visible;
        }
        _controlTimer = new DispatcherTimer { Interval = ControlDelay };
        _controlTimer.Tick += (_, _) =>
        {
            _controlTimer.Stop();
            SecondaryButtonText = Strings.Get("consent.allow_control_too");
            ControlHintText.Text = Strings.Get("consent.control_ready");
        };
        Opened += (_, _) => _controlTimer.Start();
        Closed += (_, _) => _controlTimer.Stop();
    }

    /// <summary>The engine stopped waiting: close without an answer.</summary>
    internal bool Cancelled { get; private set; }

    internal void Cancel()
    {
        Cancelled = true;
        Hide();
    }

    /// <summary>Maps the sheet's result to the engine's answer.</summary>
    internal static int AnswerFor(ContentDialogResult? result) => result switch
    {
        ContentDialogResult.Primary => Native.PromptViewOnly,
        ContentDialogResult.Secondary => Native.PromptControl,
        _ => Native.PromptDeny,
    };
}
