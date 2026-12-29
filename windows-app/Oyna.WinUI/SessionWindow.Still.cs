using System.Runtime.InteropServices.WindowsRuntime;
using System.Text;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Media;
using Microsoft.UI.Xaml.Media.Imaging;
using Microsoft.UI.Xaml.Shapes;
using Windows.Graphics.Imaging;
using Windows.Storage;
using Windows.Storage.Pickers;

namespace Oyna.WinUI;

public sealed partial class SessionWindow
{
    // Reuse the presenter's isolated grayscale picture. Never read the desktop.
    private async Task MarkStillAsync()
    {
        if (_readingPicture || _session == IntPtr.Zero || _isPaused) return;
        _readingPicture = true;
        try
        {
            ReleaseMouse();
            foreach (var (keysym, down) in _keys.Reset()) SendRawKeysym(keysym, down);
            var (bytes, count) = await CapturePictureAsync(CancellationToken.None);
            var header = Encoding.ASCII.GetString(bytes, 0, Math.Min(count, 64));
            int offset = header.IndexOf("\n255\n", StringComparison.Ordinal) + 5;
            var dims = header.Split('\n')[1].Split(' ');
            int w = int.Parse(dims[0]), h = int.Parse(dims[1]);
            if (offset < 5 || w <= 0 || h <= 0 || (long)w * h != count - offset) throw new InvalidDataException();
            var pixels = new byte[w * h * 4];
            for (int j = 0; j < pixels.Length; j += 4)
            {
                pixels[j] = pixels[j + 1] = pixels[j + 2] = bytes[offset + j / 4];
                pixels[j + 3] = 255;
            }
            var scale = Math.Min(440d / w, 360d / h);
            var panel = new Grid { Width = w * scale, Height = h * scale };
            panel.Children.Add(new Image { Source = QrCodeRenderer.CreateBitmap(pixels, w, h) });
            var ink = new Canvas { Background = new SolidColorBrush(Microsoft.UI.Colors.Transparent) };
            panel.Children.Add(ink);
            var dialog = new ContentDialog {
                XamlRoot = TopBar.XamlRoot, Content = panel, Title = Strings.Get("quick.still"),
                PrimaryButtonText = Strings.Get("quick.save"), IsPrimaryButtonEnabled = false,
                SecondaryButtonText = Strings.Get("quick.clear"), CloseButtonText = Strings.Get("ui.done")
            };
            Polyline? line = null;
            void Add(Microsoft.UI.Xaml.Input.PointerRoutedEventArgs e)
            {
                if (line == null || line.Points.Count >= 1024) return;
                var p = e.GetCurrentPoint(ink).Position;
                p.X = Math.Clamp(p.X, 0, panel.Width);
                p.Y = Math.Clamp(p.Y, 0, panel.Height);
                if (line.Points.Count == 0) line.Points.Add(new Windows.Foundation.Point(p.X - .25, p.Y));
                line.Points.Add(p);
            }
            ink.PointerPressed += (_, e) => {
                ink.CapturePointer(e.Pointer);
                if (ink.Children.Count >= 64) ink.Children.RemoveAt(0);
                line = new Polyline { Stroke = new SolidColorBrush(Microsoft.UI.Colors.Tomato),
                    StrokeThickness = 4, StrokeLineJoin = PenLineJoin.Round,
                    StrokeStartLineCap = PenLineCap.Round, StrokeEndLineCap = PenLineCap.Round };
                ink.Children.Add(line);
                Add(e);
                dialog.IsPrimaryButtonEnabled = true;
            };
            ink.PointerMoved += (_, e) => Add(e);
            ink.PointerCaptureLost += (_, _) => line = null;
            ink.PointerReleased += (_, _) => line = null;
            dialog.SecondaryButtonClick += (_, e) => {
                e.Cancel = true;
                ink.Children.Clear();
                line = null;
                dialog.IsPrimaryButtonEnabled = false;
            };
            var render = new RenderTargetBitmap();
            dialog.PrimaryButtonClick += async (_, e) => {
                var wait = e.GetDeferral();
                try { await render.RenderAsync(panel, w, h); }
                catch { e.Cancel = true; dialog.Title = Strings.Get("session.picture_error"); }
                finally { wait.Complete(); }
            };
            lock (_presenterGate)
                if (!_composition && _presenter != IntPtr.Zero) Native.oyna_presenter_set_visible(_presenter, 0);
            if (await dialog.ShowAsync() != ContentDialogResult.Primary) return;
            var picker = new FileSavePicker { SuggestedFileName = "Oyna" };
            picker.FileTypeChoices.Add("PNG", new List<string> { ".png" });
            WinRT.Interop.InitializeWithWindow.Initialize(picker, WinRT.Interop.WindowNative.GetWindowHandle(this));
            var file = await picker.PickSaveFileAsync();
            if (file == null) return;
            using var stream = await file.OpenAsync(FileAccessMode.ReadWrite);
            stream.Size = 0;
            var encoder = await BitmapEncoder.CreateAsync(BitmapEncoder.PngEncoderId, stream);
            encoder.SetPixelData(BitmapPixelFormat.Bgra8, BitmapAlphaMode.Ignore, (uint)render.PixelWidth,
                (uint)render.PixelHeight, 96, 96, (await render.GetPixelsAsync()).ToArray());
            await encoder.FlushAsync();
        }
        catch (Exception)
        {
            if (TopBar.XamlRoot != null)
                await new ContentDialog { XamlRoot = TopBar.XamlRoot, Title = Strings.Get("session.picture_error"),
                    CloseButtonText = Strings.Get("ui.done") }.ShowAsync();
        }
        finally
        {
            lock (_presenterGate)
                if (!_composition && _presenter != IntPtr.Zero) Native.oyna_presenter_set_visible(_presenter, 1);
            _readingPicture = false;
        }
    }
}
