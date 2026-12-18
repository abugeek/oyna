// The Windows key, Alt+Tab and their kin reach the computer on screen.

using Oyna.WinUI.Input;
using Xunit;

namespace Oyna.WinUI.Tests;

public sealed class SystemKeysTests
{
    [Fact]
    public void Windows_key_and_Alt_Tab_are_taken_plain_Tab_is_not()
    {
        Assert.Equal(MacKeyMapping.CommandLeft, SystemKeys.Intercept(SystemKeys.VkLeftWindows, false, false));
        Assert.Equal(MacKeyMapping.CommandRight, SystemKeys.Intercept(SystemKeys.VkRightWindows, false, false));
        Assert.Equal(SystemKeys.Tab, SystemKeys.Intercept(SystemKeys.VkTab, true, false));
        Assert.Equal(0u, SystemKeys.Intercept(SystemKeys.VkTab, false, false));
        Assert.Equal(SystemKeys.Escape, SystemKeys.Intercept(SystemKeys.VkEscape, false, true));
        Assert.Equal(0u, SystemKeys.Intercept(SystemKeys.VkEscape, false, false));
        Assert.Equal(0u, SystemKeys.Intercept('V', false, false));
    }

    [Fact]
    public void Alt_Tab_opens_the_Mac_app_switcher_until_Alt_is_let_go()
    {
        var keys = new HostKeyTranslator { HostIsMac = true };
        Assert.Equal(new[] { (0xFFE9u, true) }, keys.Translate(0xFFE9, true));
        Assert.Equal(
            new[] { (0xFFE9u, false), (MacKeyMapping.CommandLeft, true), (SystemKeys.Tab, true) },
            keys.Translate(SystemKeys.Tab, true));
        Assert.Equal(new[] { (SystemKeys.Tab, false) }, keys.Translate(SystemKeys.Tab, false));
        // A second Tab moves along the switcher.
        Assert.Equal(new[] { (SystemKeys.Tab, true) }, keys.Translate(SystemKeys.Tab, true));
        Assert.Equal(new[] { (SystemKeys.Tab, false) }, keys.Translate(SystemKeys.Tab, false));
        Assert.Equal(new[] { (MacKeyMapping.CommandLeft, false) }, keys.Translate(0xFFE9, false));
        // Afterwards keys map as before.
        Assert.Equal(new[] { (MacKeyMapping.CommandLeft, true) }, keys.Translate(MacKeyMapping.ControlLeft, true));
    }

    [Fact]
    public void A_PC_host_gets_Alt_Tab_and_the_Windows_key_as_pressed()
    {
        var keys = new HostKeyTranslator { HostIsMac = false };
        Assert.Equal(new[] { (0xFFE9u, true) }, keys.Translate(0xFFE9, true));
        Assert.Equal(new[] { (SystemKeys.Tab, true) }, keys.Translate(SystemKeys.Tab, true));
        Assert.Equal(new[] { (MacKeyMapping.CommandLeft, true) }, keys.Translate(MacKeyMapping.CommandLeft, true));
    }

    [Fact]
    public void Leaving_the_window_lets_go_of_an_open_switcher()
    {
        var keys = new HostKeyTranslator { HostIsMac = true };
        keys.Translate(0xFFE9, true);
        keys.Translate(SystemKeys.Tab, true);
        Assert.Equal(new[] { (MacKeyMapping.CommandLeft, false) }, keys.Reset());
        Assert.Empty(keys.Reset());
    }
}
