using Microsoft.UI.Xaml.Controls;

namespace Oyna.WinUI;

/// <summary>
/// The first-time-only confirmation for matching the viewer's screen (Phase 3
/// plan 11 M2).
/// </summary>
/// <remarks>
/// The PC's own screen goes dark for the session, so the person is told before
/// it happens rather than after. The answer is remembered, which is what keeps
/// this from being a prompt every session.
/// </remarks>
public sealed partial class MatchScreenSheet : ContentDialog
{
    internal MatchScreenSheet()
    {
        InitializeComponent();
    }
}
