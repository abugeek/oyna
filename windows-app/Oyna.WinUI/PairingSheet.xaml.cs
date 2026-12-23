using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Media.Imaging;

namespace Oyna.WinUI;

/// <summary>
/// The pairing sheet (F2): "Add &lt;name&gt;?", the six digits, the four
/// shapes, "This is my own device", and "Same on both screens?".
/// </summary>
public sealed partial class PairingSheet : ContentDialog
{
    private readonly string _name;
    private bool _answered;
    private bool _finished;
    private bool _typing;
    private int _myDevicesCount;
    private uint _softCap = 8;

    internal PairingSheet(string name)
    {
        _name = name;
        InitializeComponent();
        Title = Strings.Format("pairing.title", name);
        PeerText.Text = name;
        InstructionText.Text = Strings.Get("pairing.instruction");
        QuestionText.Text = Strings.Get("pairing.question");
        // One question decides the trust level: mine, saved, or this visit only.
        PrimaryButtonText = Strings.Get("pairing.yes_mine");
        SecondaryButtonText = Strings.Get("pairing.no_save");
        // Until both screens show the code there is nothing to compare, so
        // the way out is a plain Cancel; ShowCode switches it to "The codes
        // don't match".
        CloseButtonText = Strings.Get("common.cancel");
        OwnDeviceQuestionText.Text = Strings.Format("pairing.is_yours", name);
        OwnDeviceDescriptionText.Text = Strings.Get("pairing.is_yours_hint");
        OnceHintText.Content = Strings.Get("pairing.once_visit");
        AutomationProperties.SetHelpText(OnceHintText, Strings.Get("pairing.once_hint"));
    }

    /// <summary>
    /// The person answered: <see cref="Native.PairAccept"/> (save device),
    /// <see cref="Native.PairAcceptMine"/> (add to My Devices),
    /// <see cref="Native.PairAcceptOnce"/> (just this once),
    /// <see cref="Native.PairReject"/>, or <see cref="Native.PairEnterCode"/>
    /// with the typed digits. Raised once.
    /// </summary>
    internal event Action<int, string?>? Answered;

    /// <summary>
    /// Keep the sheet open after Yes so the caller can show "Waiting…" and the
    /// result. The host's half closes at once: its result shows on the other
    /// device.
    /// </summary>
    internal bool StaysOpenAfterAnswer { get; set; }

    internal void SetMyDevicesInfo(int myDevicesCount, uint softCap)
    {
        _myDevicesCount = myDevicesCount;
        _softCap = softCap == 0 ? 8 : softCap;
        UpdateOwnDeviceUi();
    }

    internal void ShowStatus(string text)
    {
        StatusText.Text = text;
    }

    /// <summary>Displays the QR code alongside the digits and emblem for scanning.</summary>
    internal void SetQrCode(WriteableBitmap? qrBitmap)
    {
        if (qrBitmap is not null)
        {
            QrCodeImage.Source = qrBitmap;
            QrContainer.Visibility = Visibility.Visible;
        }
        else
        {
            QrCodeImage.Source = null;
            QrContainer.Visibility = Visibility.Collapsed;
        }
    }

    /// <summary>Fetches the QR code from the active scan offer on the host and displays it.</summary>
    internal void LoadQrCode(IntPtr host)
    {
        if (host != IntPtr.Zero)
        {
            var qr = QrCodeRenderer.RenderQrFromHost(host);
            SetQrCode(qr);
        }
    }

    /// <summary>Both screens now show the code: ask the question.</summary>
    internal void ShowCode(string peer, string digits, byte[] shapes, byte[] colors, bool allowTyping, WriteableBitmap? qrBitmap = null)
    {
        if (_finished)
        {
            return;
        }
        if (peer.Length > 0)
        {
            PeerText.Text = peer;
        }
        DigitsText.Text = digits.Length == 6 ? $"{digits[..3]} {digits[3..]}" : digits;
        // Plan 15 AX3: the reader hears the code, not just "text".
        AutomationProperties.SetName(DigitsText, Strings.Format("pairsheet.code_a11y", DigitsText.Text));
        Emblem.Fill(EmblemHost, shapes, colors);
        AutomationProperties.SetName(EmblemHost, Emblem.Spoken(shapes, colors));
        SetQrCode(qrBitmap);
        QuestionText.Visibility = Visibility.Visible;
        OwnDevicePanel.Visibility = Visibility.Visible;
        OnceHintText.Visibility = Visibility.Visible;
        TypeCodeLink.Visibility = allowTyping ? Visibility.Visible : Visibility.Collapsed;
        StatusText.Text = string.Empty;
        UpdateOwnDeviceUi();
        IsPrimaryButtonEnabled = true;
        IsSecondaryButtonEnabled = true;
        CloseButtonText = Strings.Get("pairing.codes_differ");
    }

    /// <summary>The flow ended: show <paramref name="text"/> and a Close button.</summary>
    internal void Finish(string text)
    {
        _finished = true;
        _answered = true;
        StatusText.Text = text;
        QrContainer.Visibility = Visibility.Collapsed;
        QrCodeImage.Source = null;
        QuestionText.Visibility = Visibility.Collapsed;
        OwnDevicePanel.Visibility = Visibility.Collapsed;
        SoftCapWarningBar.IsOpen = false;
        SoftCapWarningBar.Visibility = Visibility.Collapsed;
        OnceHintText.Visibility = Visibility.Collapsed;
        TypeCodeLink.Visibility = Visibility.Collapsed;
        CodeBox.Visibility = Visibility.Collapsed;
        IsPrimaryButtonEnabled = false;
        IsSecondaryButtonEnabled = false;
        PrimaryButtonText = string.Empty;
        SecondaryButtonText = string.Empty;
        CloseButtonText = Strings.Get("common.close");
    }

    /// <summary>Close without answering, for example when the engine cancelled.</summary>
    internal void Dismiss()
    {
        _answered = true;
        _finished = true;
        QrContainer.Visibility = Visibility.Collapsed;
        QrCodeImage.Source = null;
        Hide();
    }

    private void UpdateOwnDeviceUi()
    {
        if (_typing || _finished)
        {
            return;
        }
        if (_myDevicesCount >= _softCap)
        {
            SoftCapWarningBar.Message = Strings.Format("pairing.soft_cap_warning", _softCap);
            SoftCapWarningBar.IsOpen = true;
            SoftCapWarningBar.Visibility = Visibility.Visible;
        }
        else
        {
            SoftCapWarningBar.IsOpen = false;
            SoftCapWarningBar.Visibility = Visibility.Collapsed;
        }
    }

    private void Sheet_PrimaryButtonClick(ContentDialog sender, ContentDialogButtonClickEventArgs args)
    {
        string? code = null;
        var choice = Native.PairAcceptMine;
        if (_typing)
        {
            code = new string(CodeBox.Text.Where(char.IsAsciiDigit).ToArray());
            choice = Native.PairEnterCode;
        }
        Answer(args, choice, code);
    }

    /// "No, save it": the codes match and it goes to Saved, not My Devices.
    private void Sheet_SecondaryButtonClick(ContentDialog sender, ContentDialogButtonClickEventArgs args)
    {
        Answer(args, Native.PairAccept, null);
    }

    /// "Just this visit": the codes match, but nothing is saved and Windows
    /// Hello is not asked.
    private void OnceLink_Click(object sender, RoutedEventArgs e)
    {
        if (_answered || _typing)
        {
            return;
        }
        Answer(null, Native.PairAcceptOnce, null);
        if (!StaysOpenAfterAnswer)
        {
            Hide();
        }
    }

    private void Answer(ContentDialogButtonClickEventArgs? args, int choice, string? code)
    {
        if (_answered)
        {
            if (args is not null)
            {
                args.Cancel = StaysOpenAfterAnswer;
            }
            return;
        }
        _answered = true;
        IsPrimaryButtonEnabled = false;
        IsSecondaryButtonEnabled = false;
        if (StaysOpenAfterAnswer)
        {
            if (args is not null)
            {
                args.Cancel = true;
            }
            CloseButtonText = Strings.Get("common.close");
            QuestionText.Visibility = Visibility.Collapsed;
            OwnDevicePanel.Visibility = Visibility.Collapsed;
            SoftCapWarningBar.IsOpen = false;
            SoftCapWarningBar.Visibility = Visibility.Collapsed;
            OnceHintText.Visibility = Visibility.Collapsed;
            TypeCodeLink.Visibility = Visibility.Collapsed;
            StatusText.Text = choice == Native.PairAcceptOnce
                ? Strings.Format("pairsheet.waiting", _name)
                : Strings.Format("pairsheet.waiting_hello", _name);
        }
        Answered?.Invoke(choice, code);
    }

    private void Sheet_Closed(ContentDialog sender, ContentDialogClosedEventArgs args)
    {
        // No, Escape, or the window closing: the codes were not confirmed.
        if (!_answered)
        {
            _answered = true;
            Answered?.Invoke(Native.PairReject, null);
        }
    }

    private void TypeCode_Click(object sender, RoutedEventArgs e)
    {
        _typing = true;
        TypeCodeLink.Visibility = Visibility.Collapsed;
        QuestionText.Visibility = Visibility.Collapsed;
        OwnDevicePanel.Visibility = Visibility.Collapsed;
        SoftCapWarningBar.IsOpen = false;
        SoftCapWarningBar.Visibility = Visibility.Collapsed;
        OnceHintText.Visibility = Visibility.Collapsed;
        CodeBox.Visibility = Visibility.Visible;
        IsSecondaryButtonEnabled = false;
        SecondaryButtonText = string.Empty;
        CloseButtonText = Strings.Get("common.cancel");
        PrimaryButtonText = Strings.Get("pairsheet.use_code");
        IsPrimaryButtonEnabled = false;
        CodeBox.Focus(FocusState.Programmatic);
    }

    private void CodeBox_TextChanged(object sender, TextChangedEventArgs e)
    {
        if (_typing && !_answered)
        {
            IsPrimaryButtonEnabled = CodeBox.Text.Count(char.IsAsciiDigit) == 6;
        }
    }
}
