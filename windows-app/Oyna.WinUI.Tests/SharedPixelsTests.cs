using Xunit;

namespace Oyna.WinUI.Tests;

public sealed class SharedPixelsTests
{
    [Fact]
    public void WindowFitsWithoutStretchingOrPullingInOtherPixels()
    {
        var frame = SharedPixels.Sample([12, 34, 56, 255], 1, 1, true, 0);
        Assert.Equal(640 * 360 * 4, frame.Length);
        Assert.Equal(0, frame[139 * 4]);
        Assert.Equal(12, frame[140 * 4]);
        Assert.Equal(56, frame[499 * 4 + 2]);
        Assert.Equal(0, frame[500 * 4]);
    }

    [Theory]
    [InlineData(1, 0)]
    [InlineData(2, 120)]
    [InlineData(3, 255)]
    public void WatchOnlySamplesSelectedThird(int region, int expected)
    {
        var sample = SharedPixels.Sample([0, 0, 0, 255, 120, 120, 120, 255, 255, 255, 255, 255], 1, 3, false, region);
        Assert.Equal(1024, sample.Length);
        Assert.All(sample, x => Assert.Equal(expected, (int)x));
    }

    [Fact]
    public void InvalidSurfaceSizeIsRejected()
    {
        Assert.Throws<ArgumentOutOfRangeException>(() => SharedPixels.Sample([], 100000, 100000, true, 0));
    }
}
