namespace Oyna.WinUI;

/// <summary>
/// Command-line launch options for isolated multi-instance and same-PC
/// loopback testing. Normal double-click launches pass no arguments and keep
/// default single-instance, non-loopback production behavior.
/// </summary>
internal sealed record LaunchArguments(
    string? InstanceId,
    ushort? Port,
    string? DataDir,
    bool AllowMultiInstance,
    bool AllowLocalhostDiscovery)
{
    internal static readonly LaunchArguments Default = new(
        InstanceId: null,
        Port: null,
        DataDir: null,
        AllowMultiInstance: false,
        AllowLocalhostDiscovery: false);

    internal static LaunchArguments Parse(IReadOnlyList<string>? args)
    {
        if (args is null || args.Count == 0)
        {
            return Default;
        }

        string? instanceId = null;
        ushort? port = null;
        string? dataDir = null;
        var allowMultiInstance = false;
        var allowLocalhost = false;

        for (var i = 0; i < args.Count; i++)
        {
            var raw = args[i];
            if (string.IsNullOrWhiteSpace(raw))
            {
                continue;
            }

            if (TryReadValue(args, ref i, "--instance", out var parsedInstance))
            {
                instanceId = string.IsNullOrWhiteSpace(parsedInstance) ? null : parsedInstance.Trim();
                if (instanceId is not null)
                {
                    allowMultiInstance = true;
                }
            }
            else if (TryReadValue(args, ref i, "--port", out var parsedPort))
            {
                if (ushort.TryParse(parsedPort?.Trim(), out var numericPort) && numericPort > 0)
                {
                    port = numericPort;
                }
            }
            else if (TryReadValue(args, ref i, "--data-dir", out var parsedDataDir))
            {
                dataDir = string.IsNullOrWhiteSpace(parsedDataDir) ? null : parsedDataDir.Trim();
            }
            else if (string.Equals(raw, "--multi-instance", StringComparison.OrdinalIgnoreCase))
            {
                allowMultiInstance = true;
            }
            else if (string.Equals(raw, "--allow-localhost", StringComparison.OrdinalIgnoreCase))
            {
                allowLocalhost = true;
            }
        }

        return new LaunchArguments(
            InstanceId: instanceId,
            Port: port,
            DataDir: dataDir,
            AllowMultiInstance: allowMultiInstance,
            AllowLocalhostDiscovery: allowLocalhost);
    }

    private static bool TryReadValue(IReadOnlyList<string> args, ref int index, string flag, out string? value)
    {
        var current = args[index];
        if (string.Equals(current, flag, StringComparison.OrdinalIgnoreCase))
        {
            if (index + 1 < args.Count && !args[index + 1].StartsWith("--", StringComparison.Ordinal))
            {
                index++;
                value = args[index];
            }
            else
            {
                value = null;
            }
            return true;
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
}
