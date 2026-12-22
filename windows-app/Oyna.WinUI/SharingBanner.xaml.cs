using Microsoft.UI.Windowing;
using Microsoft.UI.Xaml;
using Windows.Graphics;

namespace Oyna.WinUI;

/// <summary>
/// Small always-on-top window while someone is watching this PC: who, what
/// they can do, Pause and Stop. Wording follows the Mac's SessionBanner.
/// </summary>
public sealed partial class SharingBanner : Window
{
    private const int WidthDip = 460;
    private const int HeightDip = 68;
    private const int TopMarginDip = 12;

    private bool _closing;
    private bool _paused;

    public SharingBanner()
    {
        InitializeComponent();
        Title = Strings.Get("sharebanner.title");
        var presenter = OverlappedPresenter.Create();
        presenter.IsAlwaysOnTop = true;
        presenter.IsResizable = false;
        presenter.IsMaximizable = false;
        presenter.IsMinimizable = false;
        presenter.SetBorderAndTitleBar(true, false);
        AppWindow.SetPresenter(presenter);
        try
        {
            AppWindow.IsShownInSwitchers = false;
        }
        catch (Exception ex)
        {
            Log.Write("banner", $"IsShownInSwitchers unsupported: {ex.Message}");
        }
        // Alt+F4 must not lose the only always-visible Stop: hide is the
        // main window's call, through Update.
        AppWindow.Closing += (_, args) => args.Cancel = !_closing;
    }

    internal event Action? PauseClicked;

    internal event Action? StopClicked;

    internal bool IsShown { get; private set; }

    /// <summary>Shows the banner at the top centre of the primary screen, without taking focus.</summary>
    internal void ShowAtTop()
    {
        if (IsShown)
        {
            return;
        }
        var hwnd = WinRT.Interop.WindowNative.GetWindowHandle(this);
        var dpi = Win32.GetDpiForWindow(hwnd);
        var scale = dpi == 0 ? 1.0 : dpi / 96.0;
        var width = (int)Math.Round(WidthDip * scale);
        var height = (int)Math.Round(HeightDip * scale);
        var area = DisplayArea.GetFromWindowId(AppWindow.Id, DisplayAreaFallback.Primary).WorkArea;
        var x = area.X + ((area.Width - width) / 2);
        var y = area.Y + (int)Math.Round(TopMarginDip * scale);
        AppWindow.MoveAndResize(new RectInt32(x, y, width, height));
        AppWindow.Show(false);
        IsShown = true;
    }

    internal void HideBanner()
    {
        if (!IsShown)
        {
            return;
        }
        AppWindow.Hide();
        IsShown = false;
    }

    /// <param name="viewers">Devices watching now.</param>
    /// <param name="controlling">How many of them may also control.</param>
    /// <param name="name">The newest viewer's name, or empty when unknown.</param>
    internal void Update(uint viewers, uint controlling, bool paused, string name = "")
    {
        StopButton.Content = Strings.Get("banner.stop");
        _paused = paused;
        if (paused)
        {
            StateIcon.Glyph = "";
            TitleText.Text = Strings.Get("banner.paused");
            SubtitleText.Text = Strings.Get("banner.paused_detail");
            PauseButton.Content = Strings.Get("banner.resume");
        }
        else
        {
            StateIcon.Glyph = "";
            TitleText.Text = viewers switch
            {
                1 when name.Length > 0 => Strings.Format("banner.viewer_named", name),
                1 => Strings.Get("banner.viewer_one"),
                _ => Strings.Format("banner.viewers_many", viewers),
            };
            SubtitleText.Text = Strings.Get(controlling > 0 ? "banner.control" : "banner.watch_only");
            PauseButton.Content = Strings.Get("banner.pause");
        }
        Microsoft.UI.Xaml.Automation.AutomationProperties.SetName(
            BannerRoot, $"{TitleText.Text}. {SubtitleText.Text}");
    }

    internal void CloseBanner()
    {
        _closing = true;
        Close();
    }

    internal bool Paused => _paused;

    private void Pause_Click(object sender, RoutedEventArgs e)
    {
        PauseClicked?.Invoke();
    }

    private void Stop_Click(object sender, RoutedEventArgs e)
    {
        StopClicked?.Invoke();
    }
}
