namespace Oyna.WinUI;

/// Sampling geometry and output live for one fixed-size capture. The caller
/// consumes each result synchronously before the next frame reuses it.
internal sealed class SharedPixels
{
    private readonly int _width, _height;
    private readonly bool _share;
    private readonly int[] _columns, _rows;
    private readonly byte[] _output;

    internal SharedPixels(int width, int height, bool share, int region)
    {
        if (width <= 0 || height <= 0 || (long)width * height > 16777216 ||
            region is < 0 or > 3) throw new ArgumentOutOfRangeException();
        _width = width;
        _height = height;
        _share = share;
        _output = new byte[share ? 640 * 360 * 4 : 1024];
        var scale = Math.Min(640d / width, 360d / height);
        int w = share ? Math.Max(1, (int)(width * scale)) : 32;
        int h = share ? Math.Max(1, (int)(height * scale)) : 32;
        int top = share || region == 0 ? 0 : (region - 1) * height / 3;
        int rows = share || region == 0 ? height : Math.Max(1, height / 3);
        _columns = new int[w];
        _rows = new int[h];
        for (int x = 0; x < w; x++) _columns[x] = (int)((long)x * width / w) * 4;
        for (int y = 0; y < h; y++) _rows[y] = top + (int)((long)y * rows / h);
    }

    internal byte[] Sample(ReadOnlySpan<byte> bgra, int stride)
    {
        if (stride < _width * 4 || (long)(_height - 1) * stride + _width * 4 > bgra.Length)
            throw new ArgumentOutOfRangeException(nameof(stride));
        for (int y = 0; y < _rows.Length; y++)
        {
            var row = bgra.Slice(_rows[y] * stride, _width * 4);
            int pos = _share
                ? ((y + (360 - _rows.Length) / 2) * 640 + (640 - _columns.Length) / 2) * 4
                : y * 32;
            foreach (int x in _columns)
            {
                if (_share)
                {
                    _output[pos++] = row[x];
                    _output[pos++] = row[x + 1];
                    _output[pos++] = row[x + 2];
                    _output[pos++] = 255;
                }
                else _output[pos++] = (byte)((row[x] * 29 + row[x + 1] * 150 + row[x + 2] * 77) >> 8);
            }
        }
        return _output;
    }
}
