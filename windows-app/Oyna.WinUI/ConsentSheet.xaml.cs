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

    /// <param name="name">The asking device's name, or empty when it is not one of yours.</param>
    /// <param name="address">Shown only with Settings → Show technical details.</param>
    internal ConsentSheet(string name, string address, bool showDetails)
    {
        InitializeComponent();
        Title = name.Length > 0
            ? $"{name} wants to see your screen"
            : "A device you haven't added wants to see your screen";
        if (showDetails && address.Length > 0)
        {
            AddressText.Text = address;
            AddressText.Visibility = Visibility.Visible;
        }
        _controlTimer = new DispatcherTimer { Interval = ControlDelay };
        _controlTimer.Tick += (_, _) =>
        {
            _controlTimer.Stop();
            SecondaryButtonText = "Allow Control Too";
            ControlHintText.Text = "Control lets it move the pointer and type on this PC.";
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
