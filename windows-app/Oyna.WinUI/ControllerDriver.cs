using System;
using System.Diagnostics;
using System.IO;
using System.Security.Cryptography;
using System.Threading.Tasks;
using Windows.System;

namespace Oyna.WinUI;

/// <summary>
/// The ViGEmBus controller driver: whether it is there, and how to install it
/// (Phase 3 plan 04 M4).
/// </summary>
/// <remarks>
/// <para>
/// Oyna never installs a driver silently and never at app-install time. The
/// first time a viewer attaches a controller while the driver is missing, the
/// window asks once; saying yes runs the installer we ship beside the app,
/// which raises one UAC prompt of its own.
/// </para>
/// <para>
/// The installer is a third-party signed binary, so it is not in the source
/// tree: the release pipeline drops it next to <c>Oyna.WinUI.exe</c> and
/// <c>packaging/velopack.json</c> pins its SHA-256. A file whose hash does not
/// match is not run — a replaced installer is the one thing this path must not
/// do quietly.
/// </para>
/// </remarks>
internal static class ControllerDriver
{
    /// <summary>Not installed; the shell offers the installer.</summary>
    internal const int Missing = 0;

    /// <summary>Installed and usable.</summary>
    internal const int Ready = 1;

    /// <summary>The probe failed; the shell says why and offers nothing.</summary>
    internal const int Failed = 2;

    /// <summary>The installer's file name, beside the app.</summary>
    internal const string InstallerName = "ViGEmBus_Setup.exe";

    /// <summary>
    /// The installer's pinned SHA-256, beside the app.
    /// </summary>
    /// <remarks>
    /// A sidecar rather than a constant so the hash lives with the binary it
    /// describes: the release pipeline writes both from
    /// <c>packaging/velopack.json</c>, and a build that ships one without the
    /// other falls back to the download page instead of running an unverified
    /// installer.
    /// </remarks>
    internal const string HashName = "ViGEmBus_Setup.exe.sha256";

    /// <summary>Where a person can get the driver by hand.</summary>
    internal const string DownloadPage = "https://github.com/ViGEm/ViGEmBus/releases";

    /// <summary>The installer beside the app, when it is there and intact.</summary>
    /// <returns>The path, or <c>null</c> when there is nothing safe to run.</returns>
    internal static string? BundledInstaller()
    {
        var path = Path.Combine(AppContext.BaseDirectory, InstallerName);
        var hashPath = Path.Combine(AppContext.BaseDirectory, HashName);
        if (!File.Exists(path) || !File.Exists(hashPath))
        {
            return null;
        }
        try
        {
            var expected = File.ReadAllText(hashPath).Trim();
            if (expected.Length != 64)
            {
                Log.Write("host", "the controller installer's hash file is not a SHA-256");
                return null;
            }
            using var stream = File.OpenRead(path);
            var actual = Convert.ToHexString(SHA256.HashData(stream));
            if (!actual.Equals(expected, StringComparison.OrdinalIgnoreCase))
            {
                Log.Write("host", $"the bundled controller installer does not match its pinned hash ({actual})");
                return null;
            }
            return path;
        }
        catch (Exception error)
        {
            Log.Write("host", $"could not read the bundled controller installer: {error.Message}");
            return null;
        }
    }

    /// <summary>
    /// Runs the bundled installer, or opens the download page when there is
    /// none.
    /// </summary>
    /// <remarks>
    /// The installer asks for elevation itself, so this starts it as the
    /// current user and lets Windows raise the one prompt. A reboot the
    /// installer asks for is passed on by it, not by us.
    /// </remarks>
    /// <returns>Whether something was started.</returns>
    internal static async Task<bool> InstallAsync()
    {
        var installer = BundledInstaller();
        if (installer is null)
        {
            // No installer beside the app: send the person to the official
            // release page rather than to a mirror or a silent download.
            return await Launcher.LaunchUriAsync(new Uri(DownloadPage));
        }
        try
        {
            Process.Start(new ProcessStartInfo
            {
                FileName = installer,
                UseShellExecute = true,
            });
            Log.Write("host", "started the bundled controller installer");
            return true;
        }
        catch (Exception error)
        {
            Log.Write("host", $"could not start the controller installer: {error.Message}");
            return false;
        }
    }
}
