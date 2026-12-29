using Xunit;

namespace Oyna.WinUI.Tests;

public sealed class SharedPixelsTests
{
    [Fact]
    public void WindowFitsWithoutStretchingOrPullingInOtherPixels()
    {
        var frame = new SharedPixels(1, 1, true, 0).Sample([12, 34, 56, 255], 4);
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
        var sample = new SharedPixels(1, 3, false, region).Sample([0, 0, 0, 255, 120, 120, 120, 255, 255, 255, 255, 255], 4);
        Assert.Equal(1024, sample.Length);
        Assert.All(sample, x => Assert.Equal(expected, (int)x));
    }

    [Theory]
    [InlineData(true)]
    [InlineData(false)]
    public void SamplingDoesNotAllocateAfterSetup(bool share)
    {
        var sampler = new SharedPixels(3840, 2160, share, 0);
        var input = new byte[3840 * 2160 * 4];
        var output = sampler.Sample(input, 3840 * 4);
        var start = GC.GetAllocatedBytesForCurrentThread();
        for (int frame = 0; frame < 8; frame++)
        {
            input[0] = (byte)frame;
            sampler.Sample(input, 3840 * 4);
        }
        var allocated = GC.GetAllocatedBytesForCurrentThread() - start;
        Assert.Equal(0L, allocated);
        GC.KeepAlive(output);
    }

    [Fact]
    public void InvalidSurfaceSizeIsRejected()
    {
        Assert.Throws<ArgumentOutOfRangeException>(() => new SharedPixels(100000, 100000, true, 0));
    }

    [Fact]
    public void PaddedRowsSkipPaddingAndReuseOnlyTheReducedOutput()
    {
        var sampler = new SharedPixels(1, 2, false, 0);
        byte[] input = [0, 0, 0, 255, 50, 50, 50, 255, 120, 120, 120, 255];
        var first = sampler.Sample(input, 8);
        Assert.Equal(0, first[0]);
        Assert.Equal(120, first[^1]);
        input[8] = input[9] = input[10] = 255;
        var second = sampler.Sample(input, 8);
        Assert.Same(first, second);
        Assert.Equal(255, second[^1]);
        Assert.Throws<ArgumentOutOfRangeException>(() => sampler.Sample(input, 3));
        Assert.Throws<ArgumentOutOfRangeException>(() => sampler.Sample(input, 9));
        Assert.Throws<ArgumentOutOfRangeException>(() => sampler.Sample(input, int.MaxValue));
    }
}
