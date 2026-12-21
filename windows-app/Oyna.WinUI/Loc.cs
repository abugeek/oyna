using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Documents;
using System.Runtime.CompilerServices;

namespace Oyna.WinUI;

/// <summary>
/// Puts translated copy from <see cref="Strings"/> on XAML elements. A page
/// writes <c>local:Loc.Text="devices.title"</c> instead of a literal, and the
/// value comes from <c>Strings/&lt;lang&gt;/Resources.resw</c>.
/// <see cref="Refresh"/> re-applies every key after the language changes,
/// except where code has since put its own text on that property (a live
/// status line, for example), so it never overwrites live state.
/// </summary>
public static class Loc
{
    private enum Kind
    {
        Text,
        Content,
        Header,
        PlaceholderText,
        ToolTip,
        AutomationName,
        HelpText,
        Title,
        Message,
        OnContent,
        OffContent,
        PrimaryButtonText,
        SecondaryButtonText,
        CloseButtonText,
    }

    public static readonly DependencyProperty TextProperty = Register(nameof(Kind.Text), Kind.Text);
    public static readonly DependencyProperty ContentProperty = Register(nameof(Kind.Content), Kind.Content);
    public static readonly DependencyProperty HeaderProperty = Register(nameof(Kind.Header), Kind.Header);
    public static readonly DependencyProperty PlaceholderTextProperty = Register(nameof(Kind.PlaceholderText), Kind.PlaceholderText);
    public static readonly DependencyProperty ToolTipProperty = Register(nameof(Kind.ToolTip), Kind.ToolTip);
    public static readonly DependencyProperty AutomationNameProperty = Register(nameof(Kind.AutomationName), Kind.AutomationName);
    public static readonly DependencyProperty HelpTextProperty = Register(nameof(Kind.HelpText), Kind.HelpText);
    public static readonly DependencyProperty TitleProperty = Register(nameof(Kind.Title), Kind.Title);
    public static readonly DependencyProperty MessageProperty = Register(nameof(Kind.Message), Kind.Message);
    public static readonly DependencyProperty OnContentProperty = Register(nameof(Kind.OnContent), Kind.OnContent);
    public static readonly DependencyProperty OffContentProperty = Register(nameof(Kind.OffContent), Kind.OffContent);
    public static readonly DependencyProperty PrimaryButtonTextProperty = Register(nameof(Kind.PrimaryButtonText), Kind.PrimaryButtonText);
    public static readonly DependencyProperty SecondaryButtonTextProperty = Register(nameof(Kind.SecondaryButtonText), Kind.SecondaryButtonText);
    public static readonly DependencyProperty CloseButtonTextProperty = Register(nameof(Kind.CloseButtonText), Kind.CloseButtonText);

    public static string GetText(DependencyObject o) => (string)o.GetValue(TextProperty);
    public static void SetText(DependencyObject o, string value) => o.SetValue(TextProperty, value);
    public static string GetContent(DependencyObject o) => (string)o.GetValue(ContentProperty);
    public static void SetContent(DependencyObject o, string value) => o.SetValue(ContentProperty, value);
    public static string GetHeader(DependencyObject o) => (string)o.GetValue(HeaderProperty);
    public static void SetHeader(DependencyObject o, string value) => o.SetValue(HeaderProperty, value);
    public static string GetPlaceholderText(DependencyObject o) => (string)o.GetValue(PlaceholderTextProperty);
    public static void SetPlaceholderText(DependencyObject o, string value) => o.SetValue(PlaceholderTextProperty, value);
    public static string GetToolTip(DependencyObject o) => (string)o.GetValue(ToolTipProperty);
    public static void SetToolTip(DependencyObject o, string value) => o.SetValue(ToolTipProperty, value);
    public static string GetAutomationName(DependencyObject o) => (string)o.GetValue(AutomationNameProperty);
    public static void SetAutomationName(DependencyObject o, string value) => o.SetValue(AutomationNameProperty, value);
    public static string GetHelpText(DependencyObject o) => (string)o.GetValue(HelpTextProperty);
    public static void SetHelpText(DependencyObject o, string value) => o.SetValue(HelpTextProperty, value);
    public static string GetTitle(DependencyObject o) => (string)o.GetValue(TitleProperty);
    public static void SetTitle(DependencyObject o, string value) => o.SetValue(TitleProperty, value);
    public static string GetMessage(DependencyObject o) => (string)o.GetValue(MessageProperty);
    public static void SetMessage(DependencyObject o, string value) => o.SetValue(MessageProperty, value);
    public static string GetOnContent(DependencyObject o) => (string)o.GetValue(OnContentProperty);
    public static void SetOnContent(DependencyObject o, string value) => o.SetValue(OnContentProperty, value);
    public static string GetOffContent(DependencyObject o) => (string)o.GetValue(OffContentProperty);
    public static void SetOffContent(DependencyObject o, string value) => o.SetValue(OffContentProperty, value);
    public static string GetPrimaryButtonText(DependencyObject o) => (string)o.GetValue(PrimaryButtonTextProperty);
    public static void SetPrimaryButtonText(DependencyObject o, string value) => o.SetValue(PrimaryButtonTextProperty, value);
    public static string GetSecondaryButtonText(DependencyObject o) => (string)o.GetValue(SecondaryButtonTextProperty);
    public static void SetSecondaryButtonText(DependencyObject o, string value) => o.SetValue(SecondaryButtonTextProperty, value);
    public static string GetCloseButtonText(DependencyObject o) => (string)o.GetValue(CloseButtonTextProperty);
    public static void SetCloseButtonText(DependencyObject o, string value) => o.SetValue(CloseButtonTextProperty, value);

    /// <summary>What Loc last wrote on each element, by kind, so a refresh can tell its own text from text code set later.</summary>
    private static readonly ConditionalWeakTable<DependencyObject, Dictionary<Kind, (string Key, string Value)>> Applied = new();

    /// <summary>Every element Loc has touched; dead ones drop out on the next refresh.</summary>
    private static readonly List<WeakReference<DependencyObject>> Targets = [];

    private static DependencyProperty Register(string name, Kind kind) =>
        DependencyProperty.RegisterAttached(
            name,
            typeof(string),
            typeof(Loc),
            new PropertyMetadata(null, (d, e) =>
            {
                if (e.NewValue is string key && key.Length > 0)
                {
                    Write(d, kind, key);
                }
            }));

    /// <summary>
    /// Re-applies every key in the current <see cref="Strings.Language"/>.
    /// Call on the UI thread after the language changes.
    /// </summary>
    public static void Refresh()
    {
        Targets.RemoveAll(reference => !reference.TryGetTarget(out _));
        foreach (var reference in Targets.ToArray())
        {
            if (!reference.TryGetTarget(out var target) || !Applied.TryGetValue(target, out var kinds))
            {
                continue;
            }
            foreach (var (kind, (key, value)) in kinds.ToArray())
            {
                // Code replaced the text (a live status, a name): leave it.
                if (!string.Equals(Read(target, kind), value, StringComparison.Ordinal))
                {
                    continue;
                }
                Write(target, kind, key);
            }
        }
    }

    private static void Write(DependencyObject target, Kind kind, string key)
    {
        var value = Strings.Get(key);
        Set(target, kind, value);
        var kinds = Applied.GetOrCreateValue(target);
        if (kinds.Count == 0)
        {
            Targets.Add(new WeakReference<DependencyObject>(target));
        }
        kinds[kind] = (key, value);
    }

    private static void Set(DependencyObject target, Kind kind, string value)
    {
        switch (kind)
        {
            case Kind.Text:
                switch (target)
                {
                    case TextBlock block: block.Text = value; break;
                    case Run run: run.Text = value; break;
                    case MenuFlyoutItem item: item.Text = value; break;
                }
                break;
            case Kind.Content:
                if (target is ContentControl control)
                {
                    control.Content = value;
                }
                break;
            case Kind.Header:
                switch (target)
                {
                    case ToggleSwitch toggle: toggle.Header = value; break;
                    case ComboBox combo: combo.Header = value; break;
                    case TextBox box: box.Header = value; break;
                    case Expander expander: expander.Header = value; break;
                }
                break;
            case Kind.PlaceholderText:
                switch (target)
                {
                    case TextBox box: box.PlaceholderText = value; break;
                    case ComboBox combo: combo.PlaceholderText = value; break;
                    case AutoSuggestBox suggest: suggest.PlaceholderText = value; break;
                }
                break;
            case Kind.ToolTip:
                ToolTipService.SetToolTip(target, value);
                break;
            case Kind.AutomationName:
                AutomationProperties.SetName(target, value);
                break;
            case Kind.HelpText:
                AutomationProperties.SetHelpText(target, value);
                break;
            case Kind.Title:
                switch (target)
                {
                    case ContentDialog dialog: dialog.Title = value; break;
                    case InfoBar bar: bar.Title = value; break;
                    case TeachingTip tip: tip.Title = value; break;
                }
                break;
            case Kind.Message:
                if (target is InfoBar info)
                {
                    info.Message = value;
                }
                break;
            case Kind.OnContent:
                if (target is ToggleSwitch on)
                {
                    on.OnContent = value;
                }
                break;
            case Kind.OffContent:
                if (target is ToggleSwitch off)
                {
                    off.OffContent = value;
                }
                break;
            case Kind.PrimaryButtonText:
                if (target is ContentDialog primary)
                {
                    primary.PrimaryButtonText = value;
                }
                break;
            case Kind.SecondaryButtonText:
                if (target is ContentDialog secondary)
                {
                    secondary.SecondaryButtonText = value;
                }
                break;
            case Kind.CloseButtonText:
                if (target is ContentDialog close)
                {
                    close.CloseButtonText = value;
                }
                break;
        }
    }

    private static string? Read(DependencyObject target, Kind kind) => kind switch
    {
        Kind.Text => target switch
        {
            TextBlock block => block.Text,
            Run run => run.Text,
            MenuFlyoutItem item => item.Text,
            _ => null,
        },
        Kind.Content => (target as ContentControl)?.Content as string,
        Kind.Header => target switch
        {
            ToggleSwitch toggle => toggle.Header as string,
            ComboBox combo => combo.Header as string,
            TextBox box => box.Header as string,
            Expander expander => expander.Header as string,
            _ => null,
        },
        Kind.PlaceholderText => target switch
        {
            TextBox box => box.PlaceholderText,
            ComboBox combo => combo.PlaceholderText,
            AutoSuggestBox suggest => suggest.PlaceholderText,
            _ => null,
        },
        Kind.ToolTip => ToolTipService.GetToolTip(target) as string,
        Kind.AutomationName => AutomationProperties.GetName(target),
        Kind.HelpText => AutomationProperties.GetHelpText(target),
        Kind.Title => target switch
        {
            ContentDialog dialog => dialog.Title as string,
            InfoBar bar => bar.Title,
            TeachingTip tip => tip.Title,
            _ => null,
        },
        Kind.Message => (target as InfoBar)?.Message,
        Kind.OnContent => (target as ToggleSwitch)?.OnContent as string,
        Kind.OffContent => (target as ToggleSwitch)?.OffContent as string,
        Kind.PrimaryButtonText => (target as ContentDialog)?.PrimaryButtonText,
        Kind.SecondaryButtonText => (target as ContentDialog)?.SecondaryButtonText,
        Kind.CloseButtonText => (target as ContentDialog)?.CloseButtonText,
        _ => null,
    };
}
