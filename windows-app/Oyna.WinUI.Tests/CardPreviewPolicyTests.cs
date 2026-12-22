using Xunit;

namespace Oyna.WinUI.Tests;

/// <summary>Which device cards get a live picture, and how often.</summary>
public sealed class CardPreviewPolicyTests
{
    private const byte Saved = 1;

    private static bool Eligible(
        bool known = true,
        byte? kind = CardPreviewPolicy.KindMine,
        bool hasKey = true,
        bool nearby = true,
        bool needsUpdate = false,
        bool loginScreen = false,
        bool sessionOpen = false) =>
        CardPreviewPolicy.IsEligible(known, kind, hasKey, nearby, needsUpdate, loginScreen, sessionOpen);

    [Fact]
    public void Only_your_own_nearby_idle_devices_get_a_picture()
    {
        Assert.True(Eligible());
        Assert.False(Eligible(kind: Saved), "someone else's device");
        Assert.False(Eligible(kind: null), "not paired");
        Assert.False(Eligible(known: false), "a stranger nearby");
        Assert.False(Eligible(hasKey: false), "no trust record");
        Assert.False(Eligible(nearby: false), "asleep or away");
        Assert.False(Eligible(needsUpdate: true), "an older version");
        Assert.False(Eligible(loginScreen: true), "the sign-in screen");
        Assert.False(Eligible(sessionOpen: true), "already open in a window");
    }

    [Fact]
    public void A_device_is_asked_at_most_every_thirty_seconds()
    {
        var now = DateTimeOffset.UnixEpoch.AddDays(20_000);
        Assert.True(CardPreviewPolicy.IsDue(null, now));
        Assert.False(CardPreviewPolicy.IsDue(now.AddSeconds(-29), now));
        Assert.True(CardPreviewPolicy.IsDue(now.AddSeconds(-30), now));
        // A clock that moved back must not freeze the picture forever.
        Assert.True(CardPreviewPolicy.IsDue(now.AddMinutes(5), now));
    }

    [Theory]
    [InlineData(480u, 270u, true)]
    [InlineData(1280u, 720u, true)]
    [InlineData(0u, 270u, false)]
    [InlineData(1281u, 720u, false)]
    [InlineData(480u, 4000u, false)]
    public void Picture_sizes_are_bounded(uint width, uint height, bool accepted)
    {
        Assert.Equal(accepted, CardPreviewPolicy.AcceptsSize(width, height));
    }

    [Fact]
    public void The_mine_tier_matches_the_native_value()
    {
        // Native.DeviceKindPersonal is 0; Native.cs is not linked here.
        Assert.Equal(0, CardPreviewPolicy.KindMine);
    }
}
