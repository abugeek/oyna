using Xunit;

namespace Oyna.WinUI.Tests;

public class QrCodeRendererTests
{
    [Fact]
    public void DefaultQuietZone_IsFourModules()
    {
        Assert.Equal(4, QrCodeRenderer.DefaultQuietZone);
    }

    [Fact]
    public void EmptyOrZeroScale_ReturnsEmpty()
    {
        var pixels = QrCodeRenderer.GenerateBgraPixels([], 0, 4, 1, out var w, out var h);
        Assert.Empty(pixels);
        Assert.Equal(0, w);
        Assert.Equal(0, h);

        pixels = QrCodeRenderer.GenerateBgraPixels([1], 1, 4, 0, out w, out h);
        Assert.Empty(pixels);
        Assert.Equal(0, w);
        Assert.Equal(0, h);
    }

    [Fact]
    public void QuietZone_IsPaddedWithWhitePixels()
    {
        // 3x3 matrix where only center is dark
        byte[] modules = [
            0, 0, 0,
            0, 1, 0,
            0, 0, 0,
        ];
        const int side = 3;
        const int quiet = 4;
        const int scale = 2;

        var bgra = QrCodeRenderer.GenerateBgraPixels(modules, side, quiet, scale, out var width, out var height);

        const int expectedModules = side + quiet * 2; // 11
        const int expectedPx = expectedModules * scale; // 22
        Assert.Equal(expectedPx, width);
        Assert.Equal(expectedPx, height);
        Assert.Equal(expectedPx * expectedPx * 4, bgra.Length);

        // Check that any pixel inside the quiet zone (e.g. top-left corner) is white (255, 255, 255, 255)
        for (var y = 0; y < quiet * scale; y++)
        {
            for (var x = 0; x < width; x++)
            {
                var idx = (y * width + x) * 4;
                Assert.Equal(255, bgra[idx + 0]); // B
                Assert.Equal(255, bgra[idx + 1]); // G
                Assert.Equal(255, bgra[idx + 2]); // R
                Assert.Equal(255, bgra[idx + 3]); // A
            }
        }
    }

    [Fact]
    public void DarkModule_GeneratesBlackPixels()
    {
        // 3x3 matrix where only center (1, 1) is dark
        byte[] modules = [
            0, 0, 0,
            0, 1, 0,
            0, 0, 0,
        ];
        const int side = 3;
        const int quiet = 4;
        const int scale = 2;

        var bgra = QrCodeRenderer.GenerateBgraPixels(modules, side, quiet, scale, out var width, out _);

        // Center module coordinate in padded space is mx = 5, my = 5
        // In pixel space, it spans x in [10, 11], y in [10, 11]
        for (var py = 10; py < 12; py++)
        {
            for (var px = 10; px < 12; px++)
            {
                var idx = (py * width + px) * 4;
                Assert.Equal(0, bgra[idx + 0]);   // B
                Assert.Equal(0, bgra[idx + 1]);   // G
                Assert.Equal(0, bgra[idx + 2]);   // R
                Assert.Equal(255, bgra[idx + 3]); // A
            }
        }
    }

    [Fact]
    public void RealMatrixDimensions_CalculatesCorrectSize()
    {
        const int side = 29;
        const int quiet = 4;
        const int scale = 6;
        var modules = new byte[side * side];

        var bgra = QrCodeRenderer.GenerateBgraPixels(modules, side, quiet, scale, out var width, out var height);

        const int totalModules = side + quiet * 2; // 37
        Assert.Equal(totalModules * scale, width); // 222
        Assert.Equal(totalModules * scale, height);
        Assert.Equal(222 * 222 * 4, bgra.Length);
    }
}
