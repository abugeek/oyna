// The raw mouse delta path (Phase 3 plan 07 M2).
//
// `RawMouse` is free of Windows SDK types on purpose, so these run on any
// machine. What is checked is the arithmetic between a recorded `WM_INPUT`
// stream and the datagrams the DLL sends: nothing is lost, nothing is scaled
// twice, and no single datagram is violent.

using Oyna.WinUI.Input;
using Xunit;

namespace Oyna.WinUI.Tests;

public class RawMouseTests
{
    [Fact]
    public void Reports_accumulate_until_a_flush_takes_them()
    {
        var mouse = new RawMouse();
        mouse.Add(3, 4);
        mouse.Add(1, -2);

        Assert.True(mouse.HasPending);
        Assert.True(mouse.TryTake(out var dx, out var dy));
        Assert.Equal(4, dx);
        Assert.Equal(2, dy);
        Assert.False(mouse.HasPending);
    }

    [Fact]
    public void An_empty_accumulator_hands_out_nothing()
    {
        var mouse = new RawMouse();

        Assert.False(mouse.TryTake(out var dx, out var dy));
        Assert.Equal(0, dx);
        Assert.Equal(0, dy);
    }

    [Fact]
    public void A_flush_is_capped_and_the_rest_is_carried()
    {
        var mouse = new RawMouse();
        mouse.Add(5000, 0);

        Assert.True(mouse.TryTake(out var first, out _));
        Assert.Equal(RawMouse.MaxPerFlush, first);
        Assert.True(mouse.HasPending);

        Assert.True(mouse.TryTake(out var second, out _));
        Assert.Equal(RawMouse.MaxPerFlush, second);

        Assert.True(mouse.TryTake(out var third, out _));
        Assert.Equal(1000, third);
        Assert.False(mouse.HasPending);
    }

    [Fact]
    public void A_negative_flush_is_capped_the_same_way()
    {
        var mouse = new RawMouse();
        mouse.Add(-5000, 0);

        Assert.True(mouse.TryTake(out var first, out _));
        Assert.Equal(-RawMouse.MaxPerFlush, first);
        Assert.True(mouse.TryTake(out var second, out _));
        Assert.Equal(-RawMouse.MaxPerFlush, second);
        Assert.True(mouse.TryTake(out var third, out _));
        Assert.Equal(-1000, third);
        Assert.False(mouse.HasPending);
    }

    [Fact]
    public void Clear_drops_the_carry_too()
    {
        var mouse = new RawMouse();
        mouse.Add(5000, 5000);
        Assert.True(mouse.TryTake(out _, out _));

        mouse.Clear();

        Assert.False(mouse.HasPending);
        Assert.False(mouse.TryTake(out _, out _));
    }

    [Fact]
    public void A_recorded_flick_arrives_whole()
    {
        // A 1000 Hz mouse flicking right: forty reports of three counts each,
        // which is what `WM_INPUT` delivers for one quick movement.
        var mouse = new RawMouse();
        for (var i = 0; i < 40; i++)
        {
            mouse.Add(3, 0);
        }

        var total = 0;
        var datagrams = 0;
        while (mouse.TryTake(out var dx, out _))
        {
            total += dx;
            datagrams++;
        }

        Assert.Equal(120, total);
        // 120 counts is one datagram: the cap must not split ordinary motion.
        Assert.Equal(1, datagrams);
    }

    [Fact]
    public void A_frozen_network_does_not_lose_the_motion()
    {
        // The plan's failure case: the person keeps moving while the network is
        // frozen. Every count still arrives, spread over several datagrams.
        var mouse = new RawMouse();
        mouse.Add(7000, -3000);

        var totalX = 0;
        var totalY = 0;
        while (mouse.TryTake(out var dx, out var dy))
        {
            totalX += dx;
            totalY += dy;
        }

        Assert.Equal(7000, totalX);
        Assert.Equal(-3000, totalY);
    }
}
