using Microsoft.UI.Xaml.Controls;

namespace Oyna.WinUI;

/// <summary>
/// WinUI allows one open <see cref="ContentDialog"/> per window, so sheets
/// take turns. A sheet whose question went away while it waited (the engine
/// cancelled it) is skipped.
/// </summary>
internal sealed class DialogQueue
{
    private readonly SemaphoreSlim _gate = new(1, 1);

    /// <returns>The result, or <c>null</c> when the sheet was skipped.</returns>
    internal async Task<ContentDialogResult?> ShowAsync(ContentDialog dialog, Func<bool>? stillWanted = null)
    {
        await _gate.WaitAsync();
        try
        {
            if (stillWanted is not null && !stillWanted())
            {
                return null;
            }
            return await dialog.ShowAsync();
        }
        catch (Exception error)
        {
            Log.Write("dialog", $"could not show a sheet: {error.Message}");
            return null;
        }
        finally
        {
            _gate.Release();
        }
    }
}
