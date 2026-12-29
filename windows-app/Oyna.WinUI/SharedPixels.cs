namespace Oyna.WinUI;

internal static class SharedPixels
{
    internal static byte[] Sample(byte[] bgra, int width, int height, bool share, int region)
    {
        if (width <= 0 || height <= 0 || (long)width * height > 16777216 ||
            bgra.Length != width * height * 4 || region is < 0 or > 3) throw new ArgumentOutOfRangeException();
        var output = new byte[share ? 640 * 360 * 4 : 1024];
        var scale = Math.Min(640d / width, 360d / height);
        int w = share ? Math.Max(1, (int)(width * scale)) : 32;
        int h = share ? Math.Max(1, (int)(height * scale)) : 32;
        int top = share || region == 0 ? 0 : (region - 1) * height / 3;
        int rows = share || region == 0 ? height : Math.Max(1, height / 3);
        for (int y = 0; y < h; y++)
        for (int x = 0; x < w; x++)
        {
            int sourceY = top + (int)((long)y * rows / h);
            int sourceX = (int)((long)x * width / w);
            int offset = (sourceY * width + sourceX) * 4;
            if (share)
            {
                int pos = ((y + (360 - h) / 2) * 640 + x + (640 - w) / 2) * 4;
                output[pos] = bgra[offset];
                output[pos + 1] = bgra[offset + 1];
                output[pos + 2] = bgra[offset + 2];
                output[pos + 3] = 255;
            }
            else output[y * 32 + x] = (byte)((bgra[offset] * 29 + bgra[offset + 1] * 150 + bgra[offset + 2] * 77) >> 8);
        }
        return output;
    }
}
