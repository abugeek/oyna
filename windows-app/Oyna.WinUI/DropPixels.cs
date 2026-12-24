namespace Oyna.WinUI;

/// <summary>
/// The small sums on pixels a Drop needs. Pixels are blue, green, red and one
/// more byte, row by row. Kept free of WinUI types for the tests.
/// </summary>
internal static class DropPixels
{
    internal const int GridSide = 16;

    /// <summary>Lays premultiplied pixels on white: a photo has no see-through parts.</summary>
    internal static void OnWhite(byte[] pixels)
    {
        for (var at = 0; at + 3 < pixels.Length; at += 4)
        {
            var white = 255 - pixels[at + 3];
            for (var color = at; color < at + 3; color++)
            {
                pixels[color] = (byte)Math.Min(255, pixels[color] + white);
            }
            pixels[at + 3] = 255;
        }
    }

    /// <summary>16 by 16 average colours, red first: what the other screen shows before the preview.</summary>
    internal static byte[] Grid(byte[] pixels, int width, int height)
    {
        var grid = new byte[GridSide * GridSide * 3];
        for (var row = 0; row < GridSide; row++)
        {
            var (top, bottom) = Part(row, height);
            for (var column = 0; column < GridSide; column++)
            {
                var (left, right) = Part(column, width);
                long blue = 0, green = 0, red = 0;
                for (var y = top; y < bottom; y++)
                {
                    for (var x = left; x < right; x++)
                    {
                        var at = ((y * width) + x) * 4;
                        blue += pixels[at];
                        green += pixels[at + 1];
                        red += pixels[at + 2];
                    }
                }
                long count = (bottom - top) * (right - left);
                var into = ((row * GridSide) + column) * 3;
                grid[into] = (byte)(red / count);
                grid[into + 1] = (byte)(green / count);
                grid[into + 2] = (byte)(blue / count);
            }
        }
        return grid;
    }

    internal static byte[] FromGrid(ReadOnlySpan<byte> grid)
    {
        var pixels = new byte[GridSide * GridSide * 4];
        for (int from = 0, into = 0; into < pixels.Length; from += 3, into += 4)
        {
            pixels[into] = grid[from + 2];
            pixels[into + 1] = grid[from + 1];
            pixels[into + 2] = grid[from];
            pixels[into + 3] = 255;
        }
        return pixels;
    }

    /// <summary>The size with this longest side, or its own when it is smaller.</summary>
    internal static (uint Width, uint Height) Fit(uint width, uint height, uint side)
    {
        var longest = Math.Max(Math.Max(width, height), 1);
        if (longest <= side)
        {
            return (Math.Max(width, 1), Math.Max(height, 1));
        }
        return (Math.Max(1, (uint)((ulong)width * side / longest)), Math.Max(1, (uint)((ulong)height * side / longest)));
    }

    /// <summary>One of sixteen parts, never empty.</summary>
    private static (int From, int To) Part(int index, int length)
    {
        var from = Math.Min(index * length / GridSide, length - 1);
        return (from, Math.Max(from + 1, (index + 1) * length / GridSide));
    }
}
