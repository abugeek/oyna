namespace Oyna.WinUI;

/// <summary>
/// One instance per desktop session. The second process sets a named event and
/// exits; the first raises <see cref="Activated"/> to show its window.
/// </summary>
internal static class SingleInstance
{
    private const string DefaultMutexName = @"Local\Oyna.WinUI.Instance";
    private const string DefaultEventName = @"Local\Oyna.WinUI.Activate";

    private static Mutex? _mutex;
    private static EventWaitHandle? _activate;
    private static RegisteredWaitHandle? _wait;

    public static event Action? Activated;

    public static bool TryAcquire(string? instanceId = null, bool allowMultiInstance = false)
    {
        var (mutexName, eventName) = NamesFor(instanceId, allowMultiInstance);
        _mutex = new Mutex(initiallyOwned: true, mutexName, out var createdNew);
        if (!createdNew)
        {
            try
            {
                using var existing = EventWaitHandle.OpenExisting(eventName);
                existing.Set();
            }
            catch (Exception error) when (error is WaitHandleCannotBeOpenedException or UnauthorizedAccessException)
            {
                Log.Write("instance", $"could not signal the running instance: {error.Message}");
            }
            _mutex.Dispose();
            _mutex = null;
            return false;
        }

        _activate = new EventWaitHandle(false, EventResetMode.AutoReset, eventName);
        _wait = ThreadPool.RegisterWaitForSingleObject(
            _activate,
            (_, _) => Activated?.Invoke(),
            state: null,
            Timeout.Infinite,
            executeOnlyOnce: false);
        return true;
    }

    private static (string MutexName, string EventName) NamesFor(string? instanceId, bool allowMultiInstance)
    {
        if (!string.IsNullOrWhiteSpace(instanceId))
        {
            var suffix = SanitizeKernelSuffix(instanceId);
            return ($"{DefaultMutexName}.{suffix}", $"{DefaultEventName}.{suffix}");
        }
        if (allowMultiInstance)
        {
            var suffix = $"pid-{Environment.ProcessId}";
            return ($"{DefaultMutexName}.{suffix}", $"{DefaultEventName}.{suffix}");
        }
        return (DefaultMutexName, DefaultEventName);
    }

    private static string SanitizeKernelSuffix(string value)
    {
        var chars = value.Trim().Select(ch => char.IsLetterOrDigit(ch) || ch is '-' or '_' or '.' ? ch : '_').ToArray();
        return chars.Length == 0 ? $"pid-{Environment.ProcessId}" : new string(chars);
    }

    public static void Release()
    {
        _wait?.Unregister(null);
        _wait = null;
        _activate?.Dispose();
        _activate = null;
        _mutex?.ReleaseMutex();
        _mutex?.Dispose();
        _mutex = null;
    }
}
