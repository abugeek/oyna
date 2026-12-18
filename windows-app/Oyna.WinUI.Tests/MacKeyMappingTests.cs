// Ctrl on this PC reaches a Mac as Command, so Ctrl+C copies there.

using Oyna.WinUI.Input;
using Xunit;

namespace Oyna.WinUI.Tests;

public sealed class MacKeyMappingTests
{
    [Fact]
    public void Ctrl_and_the_Windows_key_trade_places_for_a_Mac()
    {
        Assert.Equal(MacKeyMapping.CommandLeft, MacKeyMapping.ForHost(MacKeyMapping.ControlLeft, true));
        Assert.Equal(MacKeyMapping.CommandRight, MacKeyMapping.ForHost(MacKeyMapping.ControlRight, true));
        Assert.Equal(MacKeyMapping.ControlLeft, MacKeyMapping.ForHost(MacKeyMapping.CommandLeft, true));
        Assert.Equal(MacKeyMapping.ControlRight, MacKeyMapping.ForHost(MacKeyMapping.CommandRight, true));
    }

    [Fact]
    public void Letters_stay_and_a_PC_host_gets_every_key_as_pressed()
    {
        Assert.Equal((uint)'c', MacKeyMapping.ForHost('c', true));
        Assert.Equal(MacKeyMapping.ControlLeft, MacKeyMapping.ForHost(MacKeyMapping.ControlLeft, false));
        Assert.Equal(MacKeyMapping.CommandLeft, MacKeyMapping.ForHost(MacKeyMapping.CommandLeft, false));
    }
}
