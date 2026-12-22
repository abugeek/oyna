using System.Runtime.CompilerServices;
using System.Runtime.InteropServices;

namespace Oyna.WinUI;

/// <summary>
/// One log file for the shell and one for the Rust DLL, both under
/// <c>%LOCALAPPDATA%\Oyna\logs</c>. The Rust subscriber owns <c>ffi.log</c>;
/// this class writes <c>winui.log</c>.
/// </summary>
internal static unsafe class Log
{
    private static readonly object Gate = new();
    private static string _path = string.Empty;

    /// The diagnostics folder, or empty before `Init` (a failed start).
    internal static string DirectoryPath =>
        _path.Length == 0 ? string.Empty : Path.GetDirectoryName(_path) ?? string.Empty;

    /// The log file path, for the diagnostics text.
    internal static string FilePath => _path;

    internal static void Init(string? logDirectory = null)
    {
        var directory = string.IsNullOrWhiteSpace(logDirectory)
            ? Path.Combine(
                Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData),
                "Oyna",
                "logs")
            : logDirectory;
        Directory.CreateDirectory(directory);
        _path = Path.Combine(directory, "winui.log");
        var result = Native.oyna_win_ffi_init(directory);
        if (result != Native.Ok)
        {
            Write("log", $"oyna_win_ffi_init failed: {Native.LastError()}");
        }
        Native.oyna_presenter_set_log_callback(
            (IntPtr)(delegate* unmanaged[Cdecl]<byte*, void>)&OnPresenterLog);
        Write("app", $"started, ABI {Native.oyna_win_ffi_abi_version()}");
    }

    /// Writes nothing more, so erased logs stay erased.
    internal static void Stop()
    {
        lock (Gate)
        {
            _path = string.Empty;
        }
    }

    [UnmanagedCallersOnly(CallConvs = [typeof(CallConvCdecl)])]
    private static void OnPresenterLog(byte* message)
    {
        Write("presenter", Marshal.PtrToStringUTF8((IntPtr)message) ?? string.Empty);
    }

    internal static void Write(string area, string message)
    {
        var line = $"{DateTimeOffset.Now:O} [{area}] {message}{Environment.NewLine}";
        lock (Gate)
        {
            try
            {
                if (_path.Length == 0)
                {
                    return;
                }
                File.AppendAllText(_path, line);
            }
            catch (IOException)
            {
                // Logging must never take the app down.
            }
            catch (UnauthorizedAccessException)
            {
                // Same: a locked-down profile still gets a working viewer.
            }
        }
    }
}
