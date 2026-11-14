using Microsoft.UI.Dispatching;
using Microsoft.UI.Xaml;
using Velopack;

namespace Oyna.WinUI;

/// <summary>
/// The entry point. The generated WinUI <c>Main</c> is disabled so the second
/// instance can bail out before it creates a window or the Windows App SDK
/// bootstrapper runs twice.
/// </summary>
public static class Program
{
    [STAThread]
    public static void Main(string[] args)
    {
        // Handles the installer's first-run and uninstall hooks. It must run
        // before any window or single-instance state exists.
        VelopackApp.Build().Run();

        var (instanceId, port, dataDir, allowMultiInstance) = ParseLaunchOptions(args);
        App.ConfigureLaunch(instanceId, port, dataDir, allowMultiInstance);
        if (port is > 0 && string.IsNullOrWhiteSpace(Environment.GetEnvironmentVariable("OYNA_SELF_PORT")))
        {
            Environment.SetEnvironmentVariable("OYNA_SELF_PORT", port.Value.ToString());
        }
        if (App.AllowMultiInstance && string.IsNullOrWhiteSpace(Environment.GetEnvironmentVariable("OYNA_ALLOW_LOCALHOST_DISCOVERY")))
        {
            Environment.SetEnvironmentVariable("OYNA_ALLOW_LOCALHOST_DISCOVERY", "1");
        }

        if (!SingleInstance.TryAcquire(App.InstanceId, App.AllowMultiInstance))
        {
            return;
        }

        WinRT.ComWrappersSupport.InitializeComWrappers();
        Application.Start(initialization =>
        {
            var context = new DispatcherQueueSynchronizationContext(DispatcherQueue.GetForCurrentThread());
            SynchronizationContext.SetSynchronizationContext(context);
            _ = initialization;
            _ = new App();
        });
    }

    private static (string? InstanceId, ushort? Port, string? DataDir, bool AllowMultiInstance) ParseLaunchOptions(string[] args)
    {
        string? instanceId = null;
        ushort? port = null;
        string? dataDir = null;
        var allowMulti = IsTruthyEnv("OYNA_ALLOW_MULTI_INSTANCE");

        for (var i = 0; i < args.Length; i++)
        {
            var arg = args[i];
            if (TryReadOption(args, ref i, arg, "--instance", out var instValue))
            {
                instanceId = instValue;
                allowMulti = true;
            }
            else if (TryReadOption(args, ref i, arg, "--port", out var portValue) &&
                     ushort.TryParse(portValue, out var parsedPort) && parsedPort > 0)
            {
                port = parsedPort;
            }
            else if (TryReadOption(args, ref i, arg, "--data-dir", out var dirValue))
            {
                dataDir = dirValue;
                allowMulti = true;
            }
        }

        return (instanceId, port, dataDir, allowMulti);
    }

    private static bool TryReadOption(string[] args, ref int index, string current, string flag, out string? value)
    {
        if (string.Equals(current, flag, StringComparison.OrdinalIgnoreCase))
        {
            if (index + 1 < args.Length)
            {
                index++;
                value = args[index];
                return true;
            }
            value = null;
            return false;
        }
        var prefix = flag + "=";
        if (current.StartsWith(prefix, StringComparison.OrdinalIgnoreCase))
        {
            value = current[prefix.Length..];
            return true;
        }
        value = null;
        return false;
    }

    private static bool IsTruthyEnv(string name)
    {
        var value = Environment.GetEnvironmentVariable(name);
        return string.Equals(value, "1", StringComparison.Ordinal) ||
               string.Equals(value, "true", StringComparison.OrdinalIgnoreCase);
    }
}
