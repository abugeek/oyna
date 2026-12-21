using Xunit;

namespace Oyna.WinUI.Tests;

/// <summary>
/// The live line under each device in "Devices that can open this PC".
/// </summary>
public sealed class DevicePresenceTests
{
    private const ulong Now = 1_800_000_000;
    private const ulong Hour = 3600;
    private const ulong Day = 24 * Hour;

    [Fact]
    public void Connected_beats_any_last_seen_time()
    {
        Assert.Equal(Strings.Get("devices.connected_now"), DevicePresence.Describe(true, 0, Now));
        Assert.Equal(Strings.Get("devices.connected_now"), DevicePresence.Describe(true, Now - 30 * Day, Now));
    }

    [Fact]
    public void Never_seen_says_not_used_yet()
    {
        Assert.Equal(Strings.Get("devices.never_used"), DevicePresence.Describe(false, 0, Now));
    }

    [Fact]
    public void Recent_times_stay_vague_because_last_seen_is_saved_hourly()
    {
        Assert.Equal(Strings.Get("devices.used_recently"), DevicePresence.Describe(false, Now - 5, Now));
        Assert.Equal(Strings.Get("devices.used_recently"), DevicePresence.Describe(false, Now - Hour + 1, Now));
        // A clock that moved backwards must not underflow into "years ago".
        Assert.Equal(Strings.Get("devices.used_recently"), DevicePresence.Describe(false, Now + 600, Now));
    }

    [Fact]
    public void Hours_then_yesterday_then_days()
    {
        Assert.Equal(Strings.Format("devices.used_hours", 1UL), DevicePresence.Describe(false, Now - Hour, Now));
        Assert.Equal(Strings.Format("devices.used_hours", 23UL), DevicePresence.Describe(false, Now - Day + 1, Now));
        Assert.Equal(Strings.Get("devices.used_yesterday"), DevicePresence.Describe(false, Now - Day, Now));
        Assert.Equal(Strings.Format("devices.used_days", 2UL), DevicePresence.Describe(false, Now - 2 * Day, Now));
        Assert.Equal(Strings.Format("devices.used_days", 40UL), DevicePresence.Describe(false, Now - 40 * Day - 5, Now));
    }

    [Theory]
    [InlineData("en")]
    [InlineData("es")]
    [InlineData("ru")]
    [InlineData("uz")]
    public void Every_language_has_the_presence_lines(string language)
    {
        foreach (var key in new[]
                 {
                     "devices.connected_now", "devices.used_recently", "devices.used_hours",
                     "devices.used_yesterday", "devices.used_days", "devices.never_used",
                     "consent.claimed_wants_to_see",
                 })
        {
            Assert.True(Strings.HasKey(language, key), $"{language} is missing {key}");
        }
    }

    [Theory]
    [InlineData("192.168.1.20:52000", null, "192.168.1.20:52000")]
    [InlineData("192.168.1.20:52000", "  ", "192.168.1.20:52000")]
    [InlineData("192.168.1.20:52000", "Abu's iPhone", "\u201CAbu's iPhone\u201D (192.168.1.20)")]
    [InlineData("[fe80::1]:52000", "Pixel", "\u201CPixel\u201D (fe80::1)")]
    [InlineData("fe80::1", " Pixel ", "\u201CPixel\u201D (fe80::1)")]
    public void Visitors_show_their_claimed_name_beside_the_address(string address, string? name, string expected)
    {
        Assert.Equal(expected, DevicePresence.VisitorLabel(address, name));
    }
}
