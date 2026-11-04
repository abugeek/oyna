using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;

namespace Oyna.WinUI;

/// <summary>
/// The pairing sheet (F2): "Add &lt;name&gt;?", the six digits, the four
/// shapes, and "Same on both screens?". It only shows and reports; the
/// caller owns the native pairing and answers it from <see cref="Answered"/>.
/// </summary>
public sealed partial class PairingSheet : ContentDialog
{
    private readonly string _name;
    private bool _answered;
    private bool _finished;
    private bool _typing;

    internal PairingSheet(string name)
    {
        _name = name;
        InitializeComponent();
        Title = $"Add {name}?";
        PeerText.Text = name;
    }

    /// <summary>
    /// The person answered: <see cref="Native.PairAccept"/>,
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

    internal void ShowStatus(string text)
    {
        StatusText.Text = text;
    }

    /// <summary>Both screens now show the code: ask the question.</summary>
    internal void ShowCode(string peer, string digits, byte[] shapes, byte[] colors, bool allowTyping)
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
        AutomationProperties.SetName(DigitsText, $"Code {DigitsText.Text}");
        Emblem.Fill(EmblemHost, shapes, colors);
        AutomationProperties.SetName(EmblemHost, Emblem.Spoken(shapes, colors));
        QuestionText.Visibility = Visibility.Visible;
        TypeCodeLink.Visibility = allowTyping ? Visibility.Visible : Visibility.Collapsed;
        StatusText.Text = string.Empty;
        IsPrimaryButtonEnabled = true;
    }

    /// <summary>The flow ended: show <paramref name="text"/> and a Close button.</summary>
    internal void Finish(string text)
    {
        _finished = true;
        _answered = true;
        StatusText.Text = text;
        QuestionText.Visibility = Visibility.Collapsed;
        TypeCodeLink.Visibility = Visibility.Collapsed;
        CodeBox.Visibility = Visibility.Collapsed;
        IsPrimaryButtonEnabled = false;
        PrimaryButtonText = string.Empty;
        CloseButtonText = "Close";
    }

    /// <summary>Close without answering, for example when the engine cancelled.</summary>
    internal void Dismiss()
    {
        _answered = true;
        _finished = true;
        Hide();
    }

    private void Sheet_PrimaryButtonClick(ContentDialog sender, ContentDialogButtonClickEventArgs args)
    {
        if (_answered)
        {
            args.Cancel = StaysOpenAfterAnswer;
            return;
        }
        string? code = null;
        var choice = Native.PairAccept;
        if (_typing)
        {
            code = new string(CodeBox.Text.Where(char.IsAsciiDigit).ToArray());
            choice = Native.PairEnterCode;
        }
        _answered = true;
        IsPrimaryButtonEnabled = false;
        if (StaysOpenAfterAnswer)
        {
            args.Cancel = true;
            CloseButtonText = "Close";
            QuestionText.Visibility = Visibility.Collapsed;
            TypeCodeLink.Visibility = Visibility.Collapsed;
            StatusText.Text = $"Waiting for {_name}. Windows may ask you to confirm with Windows Hello…";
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
        CodeBox.Visibility = Visibility.Visible;
        PrimaryButtonText = "Use This Code";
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
