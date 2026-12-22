using System.Runtime.InteropServices;
using Microsoft.UI.Xaml;

namespace Oyna.WinUI;

public partial class App : Application
{
    private MainWindow? _window;
    private OnboardingWindow? _onboardingWindow;

    public App()
    {
        InitializeComponent();
        UnhandledException += (_, args) =>
        {
            Log.Write("app", $"unhandled exception: {args.Exception}");
        };
    }

    /// <summary>The device identity shared by every session window.</summary>
    internal static IntPtr Identity { get; set; }

    internal static string? InstanceId { get; private set; }

    internal static string DataDirectory { get; private set; } = DefaultDataDirectory();

    internal static string DeviceDirectory => Path.Combine(DataDirectory, "device");

    /// <summary>Where versions before OynaData kept the keys; null for a separate data folder.</summary>
    internal static string? OldDeviceDirectory =>
        string.IsNullOrWhiteSpace(InstanceId) &&
        string.Equals(DataDirectory, DefaultDataDirectory(), StringComparison.OrdinalIgnoreCase)
            ? Path.Combine(
                Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData), "Oyna", "device")
            : null;

    /// <summary>Stored/fallback device name without multi-instance suffix.</summary>
    internal static string BaseDeviceName { get; private set; } = DeviceNameHelper.GuessFriendlyName();

    /// <summary>Display device name (appends <c>(instance)</c> in dev multi-instance mode only).</summary>
    internal static string DeviceName { get; private set; } = BaseDeviceName;

    internal static OnboardingState Onboarding { get; private set; } = new();

    internal static ushort HostPort { get; private set; } = Native.DefaultPort;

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

        BaseDeviceName = DeviceNameHelper.GuessFriendlyName();
        DeviceName = DeviceNameHelper.FormatDisplayName(BaseDeviceName, InstanceId);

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
            HostPort = Native.DefaultPort;
        }

        LogDirectory = !string.IsNullOrWhiteSpace(InstanceId) || !string.IsNullOrWhiteSpace(dataDir)
            ? Path.Combine(DataDirectory, "logs")
            : DefaultLogDirectory();
    }

    internal static unsafe void RefreshDeviceName()
    {
        if (Identity != IntPtr.Zero)
        {
            var buffer = stackalloc byte[256];
            if (Native.oyna_identity_device_name(Identity, buffer, 256) == Native.Ok)
            {
                var read = Marshal.PtrToStringUTF8((IntPtr)buffer);
                if (!string.IsNullOrWhiteSpace(read))
                {
                    BaseDeviceName = read;
                }
            }
        }
        DeviceName = DeviceNameHelper.FormatDisplayName(BaseDeviceName, InstanceId);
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
            var deviceDirectory = DeviceDirectory;
            if (OldDeviceDirectory is { } oldDirectory &&
                !File.Exists(Path.Combine(deviceDirectory, "identity.sealed")))
            {
                MigrateDeviceData(oldDirectory, deviceDirectory);
            }
            Directory.CreateDirectory(deviceDirectory);
            var fallbackName = BaseDeviceName;
            var result = Native.oyna_identity_open(deviceDirectory, fallbackName, out var identity);
            if (result != Native.Ok)
            {
                Fatal.Show($"Oyna could not open this device's identity.\n\n{Native.LastError()}");
                Exit();
                return;
            }
            Identity = identity;
            RefreshDeviceName();

            Onboarding = OnboardingState.Load(DataDirectory, msg => Log.Write("onboarding", msg));
            if (!string.IsNullOrWhiteSpace(Onboarding.Language))
            {
                Strings.Language = Onboarding.Language;
            }

            var isTrayLaunch = Environment.GetCommandLineArgs().Any(
                arg => string.Equals(arg, "--tray", StringComparison.OrdinalIgnoreCase));

            if (isTrayLaunch)
            {
                _window = new MainWindow();
                Log.Write("app", "started hidden for autostart");
                _window.StartSharingOnLaunch();
            }
            else
            {
                var script = OnboardingScript.Load(log: msg => Log.Write("onboarding", msg));
                var hasChosen = Native.oyna_identity_has_chosen_name(Identity, out var chosenByte) == Native.Ok &&
                                chosenByte != 0;
                if (!hasChosen || Onboarding.OnboardingVersionDone < script.Version)
                {
                    _onboardingWindow = new OnboardingWindow(
                        Onboarding,
                        isReplay: false,
                        onCompleted: (role, startDiscovery) =>
                        {
                            OpenMainWindow(role, startDiscovery);
                            _onboardingWindow = null;
                        });
                    _onboardingWindow.Activate();
                }
                else
                {
                    OpenMainWindow(Onboarding.Role, startDiscovery: false);
                }
            }

            SingleInstance.Activated += OnSecondInstance;
        }
        catch (DllNotFoundException error)
        {
            Fatal.Show(
                "oyna_win_ffi.dll was not found beside Oyna.exe.\n\nBuild the Rust DLL with:\n  cargo build -p oyna-win-ffi --release\n\n" +
                error.Message);
            Exit();
        }
        catch (Exception error)
        {
            Fatal.Show($"Oyna could not start.\n\n{error}");
            Exit();
        }
    }

    private void OpenMainWindow(string role, bool startDiscovery)
    {
        _window = new MainWindow();
        _window.ApplyOnboardingResult(role, startDiscovery);
        if (string.IsNullOrWhiteSpace(InstanceId) && Autostart.IsEnabled())
        {
            _window.StartSharingOnLaunch();
        }
        _window.Activate();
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
        if (_window is not null)
        {
            _window.DispatcherQueue.TryEnqueue(() => _window.ShowFromTray());
        }
        else if (_onboardingWindow is not null)
        {
            _onboardingWindow.DispatcherQueue.TryEnqueue(() => _onboardingWindow.Activate());
        }
    }
}
