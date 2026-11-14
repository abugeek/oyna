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

    internal static string? InstanceId { get; private set; }

    internal static string DataDirectory { get; private set; } = DefaultDataDirectory();

    internal static string DeviceDirectory => Path.Combine(DataDirectory, "device");

    internal static string DeviceName { get; private set; } = Environment.MachineName;

    internal static ushort HostPort { get; private set; } = 5901;

    internal static bool AllowMultiInstance { get; private set; }

    internal static string LogDirectory { get; private set; } = DefaultLogDirectory();

    internal static void ConfigureLaunch(
        string? instanceId,
        ushort? port,
        string? dataDir,
        bool allowMultiInstance)
    {
        InstanceId = string.IsNullOrWhiteSpace(instanceId) ? null : instanceId.Trim();
        AllowMultiInstance = allowMultiInstance;

        if (!string.IsNullOrWhiteSpace(dataDir))
        {
            DataDirectory = Path.GetFullPath(dataDir.Trim());
        }
        else if (!string.IsNullOrWhiteSpace(InstanceId))
        {
            DataDirectory = Path.Combine(DefaultDataDirectory(), $"instance-{SanitizePathSegment(InstanceId)}");
        }
        else
        {
            DataDirectory = DefaultDataDirectory();
        }

        DeviceName = string.IsNullOrWhiteSpace(InstanceId)
            ? Environment.MachineName
            : $"{Environment.MachineName} ({InstanceId})";

        if (port is > 0)
        {
            HostPort = port.Value;
        }
        else if (ushort.TryParse(Environment.GetEnvironmentVariable("OYNA_SELF_PORT"), out var envPort) && envPort > 0)
        {
            HostPort = envPort;
        }
        else
        {
            HostPort = 5901;
        }

        LogDirectory = !string.IsNullOrWhiteSpace(InstanceId) || !string.IsNullOrWhiteSpace(dataDir)
            ? Path.Combine(DataDirectory, "logs")
            : DefaultLogDirectory();
    }

    private static string DefaultDataDirectory()
    {
        var local = Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData);
        return Path.Combine(local, "OynaData");
    }

    private static string DefaultLogDirectory()
    {
        var local = Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData);
        return Path.Combine(local, "Oyna", "logs");
    }

    private static string SanitizePathSegment(string value)
    {
        var invalid = Path.GetInvalidFileNameChars();
        var chars = value.Select(ch => invalid.Contains(ch) ? '_' : ch).ToArray();
        return chars.Length == 0 ? "default" : new string(chars);
    }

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

            Log.Init(LogDirectory);
            // Keep the identity outside the Velopack install root: an update
            // replaces everything under %LOCALAPPDATA%\Oyna, and losing the
            // device key would force a new pairing after every release.
            var local = Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData);
            var deviceDirectory = DeviceDirectory;
            if (string.IsNullOrWhiteSpace(InstanceId) &&
                string.Equals(DataDirectory, DefaultDataDirectory(), StringComparison.OrdinalIgnoreCase))
            {
                var legacyDirectory = Path.Combine(local, "Oyna", "device");
                if (!File.Exists(Path.Combine(deviceDirectory, "identity.sealed")))
                {
                    MigrateDeviceData(legacyDirectory, deviceDirectory);
                }
            }
            Directory.CreateDirectory(deviceDirectory);
            var result = Native.oyna_identity_open(deviceDirectory, DeviceName, out var identity);
            if (result != Native.Ok)
            {
                Fatal.Show($"Oyna could not open this device's identity.\n\n{Native.LastError()}");
                Exit();
                return;
            }
            Identity = identity;

            _window = new MainWindow();
            // The Run entry starts Oyna with --tray at sign-in. It shares this
            // PC again without showing a window; the tray icon is the way back.
            if (Environment.GetCommandLineArgs().Any(
                    arg => string.Equals(arg, "--tray", StringComparison.OrdinalIgnoreCase)))
            {
                Log.Write("app", "started hidden for autostart");
                _window.StartSharingOnLaunch();
            }
            else
            {
                _window.Activate();
            }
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

    private static void MigrateDeviceData(string source, string destination)
    {
        if (!File.Exists(Path.Combine(source, "identity.sealed")))
        {
            return;
        }
        try
        {
            Directory.CreateDirectory(destination);
            foreach (var file in Directory.GetFiles(source))
            {
                File.Copy(file, Path.Combine(destination, Path.GetFileName(file)), overwrite: false);
            }
            Log.Write("app", $"migrated device data from {source} to {destination}");
        }
        catch (Exception error)
        {
            Log.Write("app", $"could not migrate device data: {error.Message}");
        }
    }

    private void OnSecondInstance()
    {
        _window?.DispatcherQueue.TryEnqueue(() => _window.ShowFromTray());
    }
}
