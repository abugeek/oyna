using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Media.Imaging;
using System.Runtime.InteropServices.WindowsRuntime;
using System.Text.Json;
using Windows.Graphics.Capture;
using Windows.Storage;
using Windows.Storage.Pickers;

namespace Oyna.WinUI;

public sealed partial class MainWindow
{
    private async Task ShowShared(TrustedDeviceItem peer)
    {
        static string L(string key) => Strings.Get($"sharebox.{key}");
        var root = await EnsureShownAsync(toFront: true);
        if (root == null) return;
        using var lifetime = new CancellationTokenSource();
        var token = lifetime.Token;
        CancellationTokenSource? capture = null;
        var key = peer.PublicKeyHex;
        int version = 0;
        int Publish(byte mode, byte[]? bytes = null, string name = "") =>
            Native.oyna_drop_shared(key, mode, name, bytes ?? [], bytes?.Length ?? 0);
        Task<int> Read(string item, byte[] buffer) => Task.Run(() =>
            Native.oyna_drop_shared(key, 255, item, buffer, buffer.Length), token);
        var body = new StackPanel { Spacing = 10 };
        var message = new TextBlock { TextWrapping = TextWrapping.Wrap };
        var alert = new TextBlock { TextWrapping = TextWrapping.Wrap };
        var status = new TextBlock();
        var files = new StackPanel { Spacing = 4 };
        var image = new Image { MaxHeight = 260 };
        var own = new TextBlock { TextWrapping = TextWrapping.Wrap };
        bool viewing = false, saving = false;
        using var refresh = new SemaphoreSlim(0, 1);
        int viewVersion = 0;
        Button Add(string label, Func<Task> click, StackPanel? parent = null)
        {
            var button = new Button { Content = label };
            button.Click += async (_, _) => {
                button.IsEnabled = false;
                try { await click(); }
                catch (Exception) { message.Text = L("error"); }
                finally { button.IsEnabled = true; }
            };
            (parent ?? body).Children.Add(button);
            return button;
        }
        body.Children.Add(alert);
        body.Children.Add(message);
        body.Children.Add(status);
        body.Children.Add(files);
        var toggle = Add(L("view"), () => {
            viewing = !viewing;
            viewVersion++;
            image.Source = null;
            if (refresh.CurrentCount == 0) refresh.Release();
            return Task.CompletedTask;
        });
        toggle.Visibility = Visibility.Collapsed;
        body.Children.Add(image);
        body.Children.Add(new TextBlock { Text = L("limit"), TextWrapping = TextWrapping.Wrap });
        body.Children.Add(own);
        var hwnd = WinRT.Interop.WindowNative.GetWindowHandle(this);
        Add(L("add"), async () => {
            int expected = version;
            var picker = new FileOpenPicker();
            picker.FileTypeFilter.Add("*");
            WinRT.Interop.InitializeWithWindow.Initialize(picker, hwnd);
            foreach (var file in (await picker.PickMultipleFilesAsync()).Take(32))
            {
                using var input = await file.OpenStreamForReadAsync();
                if (input.Length > 8388608) throw new InvalidDataException();
                var bytes = new byte[(int)input.Length];
                await input.ReadExactlyAsync(bytes, token);
                if (expected != version || token.IsCancellationRequested) return;
                if (Publish(1, bytes, file.Name) < 0) throw new InvalidOperationException();
                own.Text += file.Name + "\n";
            }
        });
        Add(L("folder"), async () => {
            int expected = version;
            var picker = new FolderPicker();
            picker.FileTypeFilter.Add("*");
            WinRT.Interop.InitializeWithWindow.Initialize(picker, hwnd);
            var folder = await picker.PickSingleFolderAsync();
            if (folder == null) return;
            var items = await Task.Run(() => SharedFolder.Load(folder.Path, token));
            if (expected != version || token.IsCancellationRequested) return;
            foreach (var (name, data) in items)
            {
                if (Publish(1, data, name) < 0) throw new InvalidOperationException();
                own.Text += name + "\n";
            }
        });
        body.Children.Add(new TextBlock { Text = L("folderHint"), TextWrapping = TextWrapping.Wrap });
        var controls = new StackPanel { Spacing = 6 };
        body.Children.Add(controls);
        if (OperatingSystem.IsWindowsVersionAtLeast(10, 0, 19041) && GraphicsCaptureSession.IsSupported())
        {
            var windows = new ComboBox { PlaceholderText = L("window"), DisplayMemberPath = "Title", MaxWidth = 420 };
            windows.DropDownOpened += (_, _) => windows.ItemsSource = SharedWindow.Choices().ToArray();
            controls.Children.Add(windows);
            var area = new ComboBox { ItemsSource = new[] { L("all"), L("top"), L("center"), L("bottom") }, SelectedIndex = 0 };
            async Task Start(byte mode)
            {
                if (windows.SelectedItem is not SharedWindow selection || Publish(6) < 0) throw new InvalidOperationException();
                using var run = CancellationTokenSource.CreateLinkedTokenSource(token);
                capture = run;
                controls.Visibility = Visibility.Collapsed;
                message.Text = L(mode == 2 ? "active" : "watch") + " · " + selection.Title;
                try
                {
                    await selection.RunAsync(mode, Math.Max(0, area.SelectedIndex), pixels => Publish(mode, pixels), run.Token);
                    message.Text = L(mode == 4 ? "still" : "changed");
                }
                catch (OperationCanceledException) when (run.IsCancellationRequested) { message.Text = ""; }
                finally
                {
                    Publish(5);
                    capture = null;
                    controls.Visibility = Visibility.Visible;
                }
            }
            Add(L("choose"), () => Start(2), controls);
            controls.Children.Add(area);
            Add(L("change"), () => Start(3), controls);
            Add(L("idle"), () => Start(4), controls);
        }
        void Stop(byte mode)
        {
            version++;
            capture?.Cancel();
            Publish(mode);
            own.Text = message.Text = "";
        }
        Add(L("stop"), () => { Stop(0); return Task.CompletedTask; });
        async Task Save(string id, string name, int size)
        {
            if (saving) return;
            saving = true;
            try
            {
                if (size is < 0 or > 8 * 1024 * 1024) throw new InvalidDataException();
                var bytes = new byte[size];
                if (await Read(id, bytes) != size) throw new InvalidDataException();
                if (token.IsCancellationRequested) return;
                var picker = new FileSavePicker { SuggestedFileName = name };
                var extension = Path.GetExtension(name);
                picker.FileTypeChoices.Add(L("shared"), new List<string> { extension.Length < 2 ? ".bin" : extension });
                WinRT.Interop.InitializeWithWindow.Initialize(picker, hwnd);
                var file = await picker.PickSaveFileAsync();
                if (file != null && !token.IsCancellationRequested) await FileIO.WriteBytesAsync(file, bytes);
            }
            finally { saving = false; }
        }
        async Task Poll()
        {
            string last = "", seen = "";
            string? displayed = null;
            var indexBuffer = new byte[32768];
            byte[]? pixels = null;
            while (!token.IsCancellationRequested)
            {
                int length = await Read("index", indexBuffer);
                if (token.IsCancellationRequested) break;
                using var json = length <= 0 ? null : JsonDocument.Parse(indexBuffer.AsMemory(0, length));
                var list = json?.RootElement.GetProperty("files");
                status.Text = list == null ? L("offline") : list.Value.GetArrayLength() == 0 ? L("empty") : "";
                var item = json?.RootElement.GetProperty("event").GetString();
                if (!string.IsNullOrEmpty(item) && item != seen)
                {
                    seen = item;
                    alert.Text = L(json!.RootElement.GetProperty("idle").GetBoolean() ? "still" : "changed");
                    alert.FontSize = 18;
                }
                string next = list?.GetRawText() ?? "";
                if (next != last)
                {
                    last = next;
                    files.Children.Clear();
                    if (list != null) foreach (var entry in list.Value.EnumerateArray())
                    {
                        string id = entry.GetProperty("id").GetString()!, name = entry.GetProperty("name").GetString()!;
                        int size = entry.GetProperty("size").GetInt32();
                        Add($"↓ {name} · {size:N0} B", () => Save(id, name, size), files);
                    }
                }
                bool available = json?.RootElement.GetProperty("window").GetBoolean() == true;
                if (!available) viewing = false;
                toggle.Visibility = available ? Visibility.Visible : Visibility.Collapsed;
                toggle.Content = L(viewing ? "hide" : "view");
                var revision = json != null && json.RootElement.TryGetProperty("frameId", out var idValue)
                    ? idValue.GetString() : null;
                if (!viewing)
                {
                    image.Source = null;
                    displayed = null;
                    pixels = null;
                }
                else if (revision == null || revision != displayed || image.Source == null)
                {
                    int expected = viewVersion;
                    pixels ??= new byte[640 * 360 * 4];
                    int count = await Read("frame", pixels);
                    if (token.IsCancellationRequested) break;
                    if (expected != viewVersion) continue;
                    if (count == pixels.Length)
                    {
                        var bitmap = image.Source as WriteableBitmap ?? new WriteableBitmap(640, 360);
                        using (var stream = bitmap.PixelBuffer.AsStream()) stream.Write(pixels);
                        bitmap.Invalidate();
                        image.Source = bitmap;
                        displayed = revision;
                    }
                    else
                    {
                        image.Source = null;
                        displayed = null;
                        pixels = null;
                    }
                }
                await refresh.WaitAsync(viewing ? 700 : 3000, token);
            }
        }
        var dialog = new ContentDialog { XamlRoot = root, Title = peer.DisplayName, CloseButtonText = L("close"),
            Content = new ScrollViewer { MaxHeight = 480, Content = body } };
        Task? poll = null;
        dialog.Opened += (_, _) => poll = Poll();
        try { await _dialogs.ShowAsync(dialog); }
        finally
        {
            lifetime.Cancel();
            Stop(7);
            if (poll != null)
            {
                try { await poll; }
                catch (OperationCanceledException) when (token.IsCancellationRequested) { image.Source = null; }
            }
        }

    }
}
