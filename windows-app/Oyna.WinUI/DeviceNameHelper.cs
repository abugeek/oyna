using System.Runtime.InteropServices;

namespace Oyna.WinUI;

/// <summary>
/// Produces a friendly default device name on Windows (Task 28 §3.2) without
/// exposing raw <c>DESKTOP-XXXX</c> hostnames unless no friendly guess exists.
/// Pure formatting helpers stay free of WinUI types so unit tests can run on net8.0.
/// </summary>
internal static class DeviceNameHelper
{
    internal static ushort Battery() => GetSystemPowerStatus(out var p)
        ? Battery(p.ACLineStatus, p.BatteryFlag, p.BatteryLifePercent) : (ushort)255;

    internal static ushort Battery(byte ac, byte flags, byte level)
    {
        if (flags == 255) return 255;
        if ((flags & 128) != 0) return 0x1ff;
        int state = (flags & 8) != 0 ? 3 : ac == 1 ? (level == 100 ? 4 : 5) : 2;
        return (ushort)((state << 8) | (level <= 100 ? level : 255));
    }

    private const int NameDisplay = 3;
    private const int SystemMetricsTabletPc = 86;

    internal static string GuessFriendlyName()
    {
        var displayName = ReadDisplayName();
        var userName = Environment.UserName;
        var chassis = DetectChassisType();
        return FormatFriendlyGuess(displayName, userName, chassis, Environment.MachineName);
    }

    /// <summary>
    /// Formats a friendly guess from an optional user display name, OS user name,
    /// chassis label (<c>Laptop</c>, <c>Tablet</c>, <c>PC</c>), and machine name fallback.
    /// </summary>
    internal static string FormatFriendlyGuess(
        string? displayName,
        string? userName,
        string chassis,
        string? machineNameFallback = null)
    {
        var safeChassis = string.IsNullOrWhiteSpace(chassis) ? "PC" : chassis.Trim();
        var firstWord = ExtractFirstName(displayName);
        if (string.IsNullOrEmpty(firstWord) && !IsGenericAccountName(userName))
        {
            firstWord = ExtractFirstName(userName);
        }
        if (!string.IsNullOrEmpty(firstWord))
        {
            return $"{firstWord}'s {safeChassis}";
        }
        if (!string.IsNullOrWhiteSpace(safeChassis))
        {
            return $"Windows {safeChassis}";
        }
        return string.IsNullOrWhiteSpace(machineNameFallback) ? "Windows PC" : machineNameFallback.Trim();
    }

    /// <summary>
    /// Appends <c>(instance)</c> at display time only for multi-instance dev runs
    /// (Task 28 §3.1); never persisted as the device's stored name.
    /// </summary>
    internal static string FormatDisplayName(string baseName, string? instanceId)
    {
        var clean = string.IsNullOrWhiteSpace(baseName) ? "Windows PC" : baseName.Trim();
        return string.IsNullOrWhiteSpace(instanceId)
            ? clean
            : $"{clean} ({instanceId.Trim()})";
    }

    internal static string ExtractFirstName(string? fullName)
    {
        if (string.IsNullOrWhiteSpace(fullName))
        {
            return string.Empty;
        }
        var trimmed = fullName.Trim();
        // Handle "Last, First" directory formats by taking the given name after the comma.
        var commaIndex = trimmed.IndexOf(',');
        if (commaIndex > 0 && commaIndex + 1 < trimmed.Length)
        {
            var afterComma = trimmed[(commaIndex + 1)..].Trim();
            if (!string.IsNullOrEmpty(afterComma))
            {
                trimmed = afterComma;
            }
        }
        var parts = trimmed.Split((char[]?)null, StringSplitOptions.RemoveEmptyEntries);
        if (parts.Length == 0)
        {
            return string.Empty;
        }
        var token = parts[0].Trim(',', '.', ';', ':');
        if (token.Length > 32)
        {
            token = token[..32];
        }
        return IsGenericAccountName(token) ? string.Empty : token;
    }

    internal static bool IsGenericAccountName(string? name)
    {
        if (string.IsNullOrWhiteSpace(name))
        {
            return true;
        }
        var trimmed = name.Trim();
        return string.Equals(trimmed, "SYSTEM", StringComparison.OrdinalIgnoreCase) ||
               string.Equals(trimmed, "LOCAL SERVICE", StringComparison.OrdinalIgnoreCase) ||
               string.Equals(trimmed, "NETWORK SERVICE", StringComparison.OrdinalIgnoreCase) ||
               string.Equals(trimmed, "DefaultAccount", StringComparison.OrdinalIgnoreCase) ||
               string.Equals(trimmed, "WDAGUtilityAccount", StringComparison.OrdinalIgnoreCase);
    }

    internal static string DetectChassisType()
    {
        if (OperatingSystem.IsWindows())
        {
            try
            {
                if (GetSystemPowerStatus(out var power) &&
                    power.BatteryFlag != 255 &&
                    (power.BatteryFlag & 128) == 0)
                {
                    return "Laptop";
                }
                if (GetSystemMetrics(SystemMetricsTabletPc) != 0)
                {
                    return "Tablet";
                }
            }
            catch (DllNotFoundException)
            {
                return "PC";
            }
            catch (EntryPointNotFoundException)
            {
                return "PC";
            }
        }
        return "PC";
    }

    private static string? ReadDisplayName()
    {
        if (!OperatingSystem.IsWindows())
        {
            return null;
        }
        try
        {
            uint size = 256;
            var buffer = new char[size];
            if (GetUserNameExW(NameDisplay, buffer, ref size) && size > 0)
            {
                return new string(buffer, 0, (int)size).TrimEnd('\0');
            }
            if (size > (uint)buffer.Length)
            {
                buffer = new char[size];
                if (GetUserNameExW(NameDisplay, buffer, ref size) && size > 0)
                {
                    return new string(buffer, 0, (int)size).TrimEnd('\0');
                }
            }
        }
        catch (DllNotFoundException)
        {
            return null;
        }
        catch (EntryPointNotFoundException)
        {
            return null;
        }
        return null;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct SystemPowerStatus
    {
        public byte ACLineStatus;
        public byte BatteryFlag;
        public byte BatteryLifePercent;
        public byte SystemStatusFlag;
        public uint BatteryLifeTime;
        public uint BatteryFullLifeTime;
    }

    [DllImport("secur32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool GetUserNameExW(int nameFormat, [Out] char[] userName, ref uint userNameSize);

    [DllImport("kernel32.dll", SetLastError = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool GetSystemPowerStatus(out SystemPowerStatus status);

    [DllImport("user32.dll")]
    private static extern int GetSystemMetrics(int index);
}
