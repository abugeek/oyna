using Microsoft.UI.Xaml;

namespace Oyna.WinUI;

public partial class App : Application
{
    private MainWindow? _window;

    public App()
    {
        InitializeComponent();
    }

    /// <summary>The device identity shared by every session window.</summary>
    internal static IntPtr Identity { get; set; }

    protected override void OnLaunched(LaunchActivatedEventArgs args)
    {
        try
        {
            var version = Native.oyna_win_ffi_abi_version();
            if (version != Native.AbiVersionExpected)
            {
                Fatal.Show(
                    $"Oyna.WinUI expects oyna_win_ffi ABI {Native.AbiVersionExpected}, but the DLL beside it reports {version}. Rebuild or replace the DLL.");
                Exit();
                return;
            }

            Log.Init();
            var dataDirectory = Path.Combine(
                Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData),
                "Oyna",
                "device");
            Directory.CreateDirectory(dataDirectory);
            var result = Native.oyna_identity_open(dataDirectory, Environment.MachineName, out var identity);
            if (result != Native.Ok)
            {
                Fatal.Show($"Oyna could not open this device's identity.\n\n{Native.LastError()}");
                Exit();
                return;
            }
            Identity = identity;

            _window = new MainWindow();
            _window.Activate();
            SingleInstance.Activated += OnSecondInstance;
        }
        catch (DllNotFoundException error)
        {
            Fatal.Show(
                "oyna_win_ffi.dll was not found beside Oyna.WinUI.exe.\n\nBuild the Rust DLL with:\n  cargo build -p oyna-win-ffi --release\n\n" +
                error.Message);
            Exit();
        }
        catch (Exception error)
        {
            Fatal.Show($"Oyna could not start.\n\n{error}");
            Exit();
        }
    }

    private void OnSecondInstance()
    {
        _window?.DispatcherQueue.TryEnqueue(() => _window.ShowFromTray());
    }
}
