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

        if (!SingleInstance.TryAcquire())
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
}
