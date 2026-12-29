using Xunit;

namespace Oyna.WinUI.Tests;

public class StartupFramesTests
{
    [Fact]
    public void CallbackStorageCanBeReusedBeforePresenterStarts()
    {
        var data = new byte[] { 42 };
        var startup = new StartupFrames();
        startup.Add(data, 0, false);
        Assert.Empty(startup.Frames);
        Assert.True(startup.NeedsKeyframe);
        startup.Add(data, 1, true);
        data[0] = 43;
        startup.Add(data, 2, false);
        Assert.False(startup.NeedsKeyframe);
        Assert.Equal(42, startup.Frames[0].Data[0]);
        Assert.Equal(43, startup.Frames[1].Data[0]);
        startup.Add(data, 3, true);
        Assert.Equal(3UL, Assert.Single(startup.Frames).Pts);
    }

    [Fact]
    public void OverflowKeepsTheDecodablePrefixAndRequestsRecovery()
    {
        var startup = new StartupFrames();
        for (ulong i = 0; i <= StartupFrames.Capacity; i++) startup.Add([1], i, i == 0);
        Assert.True(startup.NeedsKeyframe);
        Assert.Equal(StartupFrames.Capacity, startup.Frames.Count);
        Assert.True(startup.Frames[0].Keyframe);
        startup.Add(new byte[StartupFrames.ByteLimit + 1], 10, true);
        Assert.Empty(startup.Frames);
        startup.Add([2], 11, false);
        Assert.Empty(startup.Frames);
        startup.Add([3], 12, true);
        Assert.False(startup.NeedsKeyframe);
        Assert.Equal(12UL, Assert.Single(startup.Frames).Pts);
        startup.Reset();
        Assert.Empty(startup.Frames);
    }
}
