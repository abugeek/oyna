using System.Numerics;
using Microsoft.UI.Input;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Automation.Peers;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Hosting;
using Microsoft.UI.Xaml.Input;
using Microsoft.UI.Xaml.Media;
using Windows.UI.ViewManagement;

namespace Oyna.WinUI;

/// <summary>One thing behind a card.</summary>
internal sealed record CardAction(string Id, string Label, string Glyph, Action Run, bool Removes = false);

/// <summary>
/// A card that slides sideways, by finger, pen or two fingers on a touchpad,
/// to show its common actions. Everything here is also in the card's menu, so
/// nobody needs the gesture. One card is open at a time
/// (native-experience.md §4).
/// </summary>
public sealed partial class SwipeCard : Grid
{
    private static SwipeCard? s_open;

    /// <summary>A card is open or being slid; replacing cards now would shut it under the finger.</summary>
    internal static bool IsAnyOpen => s_open is not null;

    /// <summary>The last open card closed.</summary>
    internal static event Action? AllClosed;

    internal static void CloseOpen() => s_open?.Close();

    private static void SetOpen(SwipeCard? card)
    {
        var closed = s_open is not null && card is null;
        s_open = card;
        if (closed)
        {
            AllClosed?.Invoke();
        }
    }

    private readonly StackPanel _actions = new() { Orientation = Orientation.Horizontal, Visibility = Visibility.Collapsed };
    private readonly DispatcherTimer _settle = new() { Interval = TimeSpan.FromMilliseconds(140) };
    private List<CardAction> _start = [];
    private List<CardAction> _end = [];
    private UIElement? _face;
    private double _offset;
    private bool _sliding;
    /// <summary>The side this slide belongs to: 1 right, -1 left, 0 not decided yet.</summary>
    private int _side;
    private DateTime _slidAt;

    public SwipeCard()
    {
        // Up and down stay with the page.
        ManipulationMode = ManipulationModes.TranslateX | ManipulationModes.System;
        // A closed card must not leave a gap where a finger falls through.
        Background = new SolidColorBrush(Microsoft.UI.Colors.Transparent);
        SizeChanged += (_, e) => Clip = new RectangleGeometry { Rect = new Windows.Foundation.Rect(0, 0, e.NewSize.Width, e.NewSize.Height) };
        ManipulationStarted += OnSlideStarted;
        ManipulationDelta += OnSlide;
        ManipulationCompleted += OnSlideEnded;
        PointerWheelChanged += OnWheel;
        _settle.Tick += (_, _) => Settle(0);
        Unloaded += (_, _) => Reset();
    }

    /// <summary>What is behind the card now: to its left, and to its right with the last one at the edge.</summary>
    internal Func<(List<CardAction> Start, List<CardAction> End)> Actions { get; set; } = () => ([], []);

    /// <summary>Closed at once, for a card that now shows another device.</summary>
    internal void Reset()
    {
        _settle.Stop();
        _sliding = false;
        if (s_open == this)
        {
            SetOpen(null);
        }
        Move(0, animate: false);
    }

    /// <summary>
    /// Whether a click belongs to the gesture: it closes an open card, and a
    /// slide that ends on the card is no click at all.
    /// </summary>
    internal bool TakesClick()
    {
        if (_offset != 0)
        {
            Close();
            return true;
        }
        return DateTime.UtcNow - _slidAt < TimeSpan.FromMilliseconds(300);
    }

    private void Close()
    {
        if (s_open == this)
        {
            SetOpen(null);
        }
        Move(0, animate: true);
    }

    private bool Begin()
    {
        if (!_sliding)
        {
            _sliding = true;
            _side = Math.Sign(_offset);
            if (_offset == 0)
            {
                (_start, _end) = Actions();
            }
            if (s_open != this)
            {
                s_open?.Close();
                SetOpen(this);
            }
        }
        return _start.Count + _end.Count > 0;
    }

    private void Slide(double by)
    {
        var to = SwipePolicy.Hold(_offset + by, _start.Count, _end.Count);
        Move(SwipePolicy.SameSide(to, _side), animate: false);
        _side = SwipePolicy.Side(_side, _offset);
        if (Math.Abs(_offset) > SwipePolicy.Slack)
        {
            _slidAt = DateTime.UtcNow;
        }
    }

    private void Settle(double speed)
    {
        _settle.Stop();
        _sliding = false;
        var rest = SwipePolicy.SameSide(SwipePolicy.Rest(_offset, speed, _start.Count, _end.Count), _side);
        if (rest == 0 && s_open == this)
        {
            SetOpen(null);
        }
        Move(rest, animate: true);
    }

    private void OnSlideStarted(object sender, ManipulationStartedRoutedEventArgs e)
    {
        // A mouse has the menu on its right button.
        if (e.PointerDeviceType == PointerDeviceType.Mouse || !Begin())
        {
            _sliding = false;
            e.Complete();
        }
    }

    private void OnSlide(object sender, ManipulationDeltaRoutedEventArgs e)
    {
        if (_sliding && !e.IsInertial)
        {
            Slide(e.Delta.Translation.X);
            e.Handled = true;
        }
    }

    private void OnSlideEnded(object sender, ManipulationCompletedRoutedEventArgs e)
    {
        if (_sliding)
        {
            Settle(e.Velocities.Linear.X * 1000);
            e.Handled = true;
        }
    }

    /// <summary>Two fingers on a touchpad come as a wheel that turns sideways, with no end.</summary>
    private void OnWheel(object sender, PointerRoutedEventArgs e)
    {
        var turn = e.GetCurrentPoint(this).Properties;
        if (!turn.IsHorizontalMouseWheel || !Begin())
        {
            return;
        }
        // The wheel turns to the right when the content should move left.
        Slide(-turn.MouseWheelDelta);
        _settle.Stop();
        _settle.Start();
        e.Handled = true;
    }

    // MARK: How it looks

    private void Move(double offset, bool animate)
    {
        var from = _offset;
        _offset = offset;
        // The card itself is what the template put inside.
        _face ??= Children.FirstOrDefault(child => child != _actions);
        if (_face is null || (from == 0 && offset == 0))
        {
            return;
        }
        if (offset != 0 && (from == 0 || Math.Sign(from) != Math.Sign(offset)))
        {
            ShowActions(offset > 0);
        }
        ElementCompositionPreview.SetIsTranslationEnabled(_face, true);
        var visual = ElementCompositionPreview.GetElementVisual(_face);
        var to = new Vector3((float)offset, 0, 0);
        if (!animate || !new UISettings().AnimationsEnabled)
        {
            visual.Properties.InsertVector3("Translation", to);
            HideWhenClosed();
            return;
        }
        var spec = OynaMotionPolicy.Resolve(MotionProfile.Snap, animationsEnabled: true);
        var spring = visual.Compositor.CreateSpringVector3Animation();
        spring.FinalValue = to;
        spring.DampingRatio = spec.DampingRatio;
        spring.Period = TimeSpan.FromMilliseconds(45);
        var batch = visual.Compositor.CreateScopedBatch(Microsoft.UI.Composition.CompositionBatchTypes.Animation);
        visual.StartAnimation("Translation", spring);
        batch.End();
        batch.Completed += (_, _) => HideWhenClosed();
    }

    /// <summary>Not there at all while closed, so the keyboard and Narrator can't land behind the card.</summary>
    private void HideWhenClosed()
    {
        if (_offset == 0)
        {
            _actions.Visibility = Visibility.Collapsed;
            _actions.Children.Clear();
        }
    }

    private void ShowActions(bool atStart)
    {
        if (!Children.Contains(_actions))
        {
            Children.Insert(0, _actions);
        }
        _actions.HorizontalAlignment = atStart ? HorizontalAlignment.Left : HorizontalAlignment.Right;
        _actions.Children.Clear();
        foreach (var action in atStart ? _start : _end)
        {
            _actions.Children.Add(ButtonFor(action));
        }
        _actions.Visibility = Visibility.Visible;
    }

    private Button ButtonFor(CardAction action)
    {
        var label = action.Label.TrimEnd('…', '.');
        var content = new StackPanel { Spacing = 6 };
        content.Children.Add(new FontIcon { Glyph = action.Glyph, FontSize = 18 });
        content.Children.Add(new TextBlock
        {
            Text = label,
            Style = (Style)Application.Current.Resources["CaptionTextBlockStyle"],
            TextAlignment = TextAlignment.Center,
            TextWrapping = TextWrapping.Wrap,
            TextTrimming = TextTrimming.CharacterEllipsis,
            MaxLines = 3,
        });
        var button = new Button
        {
            Width = SwipePolicy.ActionWidth - 6,
            Margin = new Thickness(3, 0, 3, 0),
            Padding = new Thickness(4),
            VerticalAlignment = VerticalAlignment.Stretch,
            CornerRadius = new CornerRadius(14),
            Content = content,
        };
        if (action.Removes)
        {
            button.Foreground = (Brush)Application.Current.Resources["SystemFillColorCriticalBrush"];
        }
        AutomationProperties.SetName(button, label);
        AutomationProperties.SetAutomationId(button, action.Id);
        button.Click += (_, _) =>
        {
            Close();
            action.Run();
        };
        return button;
    }

    protected override AutomationPeer OnCreateAutomationPeer() => new FrameworkElementAutomationPeer(this);
}
