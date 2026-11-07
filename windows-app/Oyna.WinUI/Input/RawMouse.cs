// Raw mouse motion, coalesced into the deltas the DLL sends (Phase 3 plan 07 M2).
//
// This file is deliberately free of Windows SDK types: it takes plain numbers
// and returns plain numbers, so the test project can compile it on any machine
// and the rules can be checked against recorded `WM_INPUT` values without a
// mouse. `RawMouseInput` is the only place that touches `user32`.
//
// Nothing here scales or remembers a total. The DLL owns the running total and
// the sensitivity (Phase 3 plan 07 M1), so this only adds up what Windows
// reported and hands it over in pieces small enough to be one datagram.

namespace Oyna.WinUI.Input;

/// Accumulates raw mouse motion and hands out one datagram's worth at a time.
internal sealed class RawMouse
{
    /// The most one datagram may carry on an axis.
    ///
    /// A person who flicks the mouse while the network is frozen would otherwise
    /// send a single violent jump when it recovers. The excess is carried rather
    /// than dropped, so the motion still arrives — just over more than one
    /// datagram, which is what keeps a long freeze from becoming a lost turn.
    public const int MaxPerFlush = 2000;

    private int _pendingX;
    private int _pendingY;
    private int _carryX;
    private int _carryY;

    /// True while any motion is waiting to be sent, carried or not.
    public bool HasPending => _pendingX != 0 || _pendingY != 0 || _carryX != 0 || _carryY != 0;

    /// Adds one raw report. Windows reports motion in device units, which are
    /// already the unaccelerated counts a game wants.
    public void Add(int dx, int dy)
    {
        _pendingX += dx;
        _pendingY += dy;
    }

    /// Takes the next delta to send.
    ///
    /// Returns false when nothing is pending. A delta that would exceed
    /// [`MaxPerFlush`] is clamped and the remainder is kept for the next call,
    /// so no motion is lost and no datagram is violent.
    public bool TryTake(out short dx, out short dy)
    {
        if (!HasPending)
        {
            dx = 0;
            dy = 0;
            return false;
        }
        var x = _pendingX + _carryX;
        var y = _pendingY + _carryY;
        _pendingX = 0;
        _pendingY = 0;
        _carryX = 0;
        _carryY = 0;
        if (x > MaxPerFlush)
        {
            _carryX = x - MaxPerFlush;
            x = MaxPerFlush;
        }
        else if (x < -MaxPerFlush)
        {
            _carryX = x + MaxPerFlush;
            x = -MaxPerFlush;
        }
        if (y > MaxPerFlush)
        {
            _carryY = y - MaxPerFlush;
            y = MaxPerFlush;
        }
        else if (y < -MaxPerFlush)
        {
            _carryY = y + MaxPerFlush;
            y = -MaxPerFlush;
        }
        dx = (short)x;
        dy = (short)y;
        return true;
    }

    /// Drops everything, including the carry.
    ///
    /// Called when the lock is released: motion that happened while the person
    /// was reaching for Ctrl+Alt is not motion they meant to aim with.
    public void Clear()
    {
        _pendingX = 0;
        _pendingY = 0;
        _carryX = 0;
        _carryY = 0;
    }
}
