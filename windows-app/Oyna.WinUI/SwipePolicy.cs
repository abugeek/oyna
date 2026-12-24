namespace Oyna.WinUI;

/// <summary>
/// How a card that slides sideways behaves, in effective pixels: right is
/// positive. Kept free of WinUI types for the tests.
/// </summary>
internal static class SwipePolicy
{
    /// <summary>One action behind a card.</summary>
    internal const double ActionWidth = 88;

    /// <summary>Pixels a second that open or close a card by themselves.</summary>
    private const double Flick = 500;

    /// <summary>A slide shorter than this was a shaky tap.</summary>
    internal const double Slack = 6;

    /// <summary>How far the card may go now: never to a side with nothing behind it.</summary>
    internal static double Hold(double offset, int start, int end) =>
        Math.Clamp(offset, -end * ActionWidth, start * ActionWidth);

    /// <summary>Where a card that was let go comes to rest: open on one side, or closed.</summary>
    internal static double Rest(double offset, double speed, int start, int end)
    {
        var open = offset > 0 ? start * ActionWidth : -end * ActionWidth;
        if (open == 0)
        {
            return 0;
        }
        if (Math.Abs(speed) >= Flick)
        {
            return Math.Sign(speed) == Math.Sign(open) ? open : 0;
        }
        return Math.Abs(offset) >= Math.Abs(open) / 2 ? open : 0;
    }
}
