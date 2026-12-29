using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Input;
using Microsoft.UI.Xaml.Media;
using Microsoft.UI.Xaml.Shapes;

namespace Oyna.WinUI;

public sealed partial class SessionWindow
{
    private bool _drawing;
    private readonly Canvas _ink = new() { IsHitTestVisible = false };
    private readonly DispatcherTimer _fadeInk = new() { Interval = TimeSpan.FromMilliseconds(60) };
    private long _inkTime;
    private Polyline? _stroke;

    private void ToggleDrawing()
    {
        _drawing = !_drawing;
        if (_drawing)
        {
            ReleaseMouse();
            InputLayer.Children.Add(_ink);
            _fadeInk.Tick += FadeInk;
            _fadeInk.Start();
        }
        else
        {
            _fadeInk.Stop();
            _fadeInk.Tick -= FadeInk;
            InputLayer.Children.Remove(_ink);
            ClearInk();
        }
    }

    private void ClearInk()
    {
        _stroke = null;
        _ink.Children.Clear();
        if (_session != IntPtr.Zero) Native.oyna_session_mark(_session, 35, 0);
    }

    private void FadeInk(object? sender, object args)
    {
        var age = Environment.TickCount64 - _inkTime;
        _ink.Opacity = Math.Clamp((2400 - age) / 600.0, 0, 1);
        if (age > 2400 && _ink.Children.Count != 0)
        {
            _stroke = null;
            _ink.Children.Clear();
        }
    }

    private void DrawAt(PointerRoutedEventArgs e, bool start)
    {
        e.Handled = true;
        if (start)
        {
            InputLayer.CapturePointer(e.Pointer);
            if (_ink.Children.Count >= 64) _ink.Children.RemoveAt(0);
            _stroke = new Polyline { Stroke = new SolidColorBrush(Microsoft.UI.Colors.Tomato),
                StrokeThickness = 5, StrokeLineJoin = PenLineJoin.Round, StrokeStartLineCap = PenLineCap.Round,
                StrokeEndLineCap = PenLineCap.Round };
            _ink.Children.Add(_stroke);
        }
        if (_stroke == null || _stroke.Points.Count >= 512) return;
        var p = e.GetCurrentPoint(VideoPanel).Position;
        _ink.Opacity = 1;
        _inkTime = Environment.TickCount64;
        if (start) _stroke.Points.Add(new Windows.Foundation.Point(p.X - 1, p.Y));
        _stroke.Points.Add(p);
        static uint Unit(double v, double size) => (uint)(65535 * Math.Clamp(v / Math.Max(size, 1), 0, 1));
        uint packed = (Unit(p.X, VideoPanel.ActualWidth) << 16) | Unit(p.Y, VideoPanel.ActualHeight);
        if (_session != IntPtr.Zero && !_isPaused)
            Native.oyna_session_mark(_session, start ? (byte)33 : (byte)34, packed);
    }
}
