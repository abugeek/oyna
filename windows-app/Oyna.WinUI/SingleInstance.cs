namespace Oyna.WinUI;

/// <summary>
/// One instance per desktop session. The second process sets a named event and
/// exits; the first raises <see cref="Activated"/> to show its window.
/// </summary>
internal static class SingleInstance
{
    private const string MutexName = @"Local\Oyna.WinUI.Instance";
    private const string EventName = @"Local\Oyna.WinUI.Activate";

    private static Mutex? _mutex;
    private static EventWaitHandle? _activate;
    private static RegisteredWaitHandle? _wait;

    public static event Action? Activated;

    public static bool TryAcquire()
    {
        _mutex = new Mutex(initiallyOwned: true, MutexName, out var createdNew);
        if (!createdNew)
        {
            try
            {
                using var existing = EventWaitHandle.OpenExisting(EventName);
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

        _activate = new EventWaitHandle(false, EventResetMode.AutoReset, EventName);
        _wait = ThreadPool.RegisterWaitForSingleObject(
            _activate,
            (_, _) => Activated?.Invoke(),
            state: null,
            Timeout.Infinite,
            executeOnlyOnce: false);
        return true;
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
