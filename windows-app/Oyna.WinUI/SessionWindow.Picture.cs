using System.Diagnostics;
using System.Text;
using Microsoft.UI.Xaml.Controls;

namespace Oyna.WinUI;

public sealed partial class SessionWindow
{
    private bool _readingPicture;

    // Read the next rendered frame. Never capture overlapping windows or save a screenshot.
    private async Task ReadPictureAsync()
    {
        if (_readingPicture || _session == IntPtr.Zero || _isPaused) return;
        _readingPicture = true;
        var result = new TextBox
        {
            IsReadOnly = true, AcceptsReturn = true, MaxHeight = 420,
            TextWrapping = Microsoft.UI.Xaml.TextWrapping.Wrap,
            Text = Strings.Get("session.picture_reading")
        };
        result.CopyingToClipboard += (_, _) => _lastClipboardText = result.SelectedText;
        var dialog = new ContentDialog
        {
            XamlRoot = TopBar.XamlRoot, Title = Strings.Get("session.picture_text"),
            Content = result, CloseButtonText = Strings.Get("ui.done")
        };
        using var timeout = new CancellationTokenSource(TimeSpan.FromSeconds(20));
        dialog.Closed += (_, _) => timeout.Cancel();
        try
        {
            ReleaseMouse();
            foreach (var (keysym, down) in _keys.Reset()) SendRawKeysym(keysym, down);
            var shown = dialog.ShowAsync();
            try
            {
                result.Text = await RecognizePictureAsync(timeout.Token);
            }
            catch (Exception)
            {
                result.Text = Strings.Get("session.picture_error");
            }
            lock (_presenterGate)
            {
                if (!_composition && _presenter != IntPtr.Zero) Native.oyna_presenter_set_visible(_presenter, 0);
            }
            await shown;
        }
        finally
        {
            lock (_presenterGate)
            {
                if (!_composition && _presenter != IntPtr.Zero) Native.oyna_presenter_set_visible(_presenter, 1);
            }
            _readingPicture = false;
        }
    }

    private async Task<string> RecognizePictureAsync(CancellationToken token)
    {
        var folder = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.ProgramFiles), "Tesseract-OCR");
        var exe = Path.Combine(folder, "tesseract.exe");
        var languages = new[] { "eng", "rus", "uzb", "uzb_cyrl", "spa" }
            .Where(lang => File.Exists(Path.Combine(folder, "tessdata", lang + ".traineddata"))).ToArray();
        if (!File.Exists(exe) || languages.Length == 0) return Strings.Get("session.picture_install");

        var (bytes, count) = await CapturePictureAsync(token);
        var start = new ProcessStartInfo(exe)
        {
            UseShellExecute = false, CreateNoWindow = true, WorkingDirectory = folder,
            RedirectStandardInput = true, RedirectStandardOutput = true,
            StandardOutputEncoding = Encoding.UTF8,
            ArgumentList = { "stdin", "stdout", "--tessdata-dir", Path.Combine(folder, "tessdata"),
                "-l", string.Join("+", languages) }
        };
        using var process = Process.Start(start) ?? throw new InvalidOperationException();
        try
        {
            var output = process.StandardOutput.ReadToEndAsync(token);
            await process.StandardInput.BaseStream.WriteAsync(bytes.AsMemory(0, count), token);
            process.StandardInput.Close();
            await process.WaitForExitAsync(token);
            var text = (await output).Trim();
            if (process.ExitCode != 0) return Strings.Get("session.picture_error");
            return text.Length == 0 ? Strings.Get("session.picture_empty") : text;
        }
        finally
        {
            if (!process.HasExited) process.Kill();
        }
    }

    private async Task<(byte[] Pixels, int Count)> CapturePictureAsync(CancellationToken token)
    {
        var bytes = new byte[16 * 1024 * 1024 + 64];
        int count = 0;
        lock (_presenterGate)
        {
            if (_presenter == IntPtr.Zero || Native.oyna_presenter_picture(_presenter, null, 0) < 0)
                throw new InvalidOperationException();
        }
        try
        {
            _ = Native.oyna_session_request_keyframe(_session);
            for (int i = 0; i < 60 && count == 0; i++)
            {
                await Task.Delay(40, token);
                lock (_presenterGate)
                {
                    if (_presenter == IntPtr.Zero) throw new InvalidOperationException();
                    count = Native.oyna_presenter_picture(_presenter, bytes, bytes.Length);
                }
            }
            if (count <= 0) throw new InvalidOperationException();
        }
        finally
        {
            lock (_presenterGate)
            {
                if (_presenter != IntPtr.Zero) Native.oyna_presenter_picture(_presenter, null, 1);
            }
        }

        return (bytes, count);
    }
}
