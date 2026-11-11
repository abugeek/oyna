using System;
#if WINDOWS
using System.IO;
using System.Runtime.InteropServices.WindowsRuntime;
using Microsoft.UI.Xaml.Media.Imaging;
#endif

namespace Oyna.WinUI;

/// <summary>
/// Renders a QR code matrix into 32-bit BGRA pixels and a <c>WriteableBitmap</c>
/// with a 4-module quiet zone (Milestone 01-M4).
/// </summary>
internal static class QrCodeRenderer
{
    public const int DefaultQuietZone = 4;

    /// <summary>
    /// Generates 32-bit BGRA pixel bytes for a row-major QR matrix with a quiet zone.
    /// </summary>
    /// <param name="modules">Row-major modules (0 for white/light, 1 for black/dark).</param>
    /// <param name="side">Modules per side (excluding quiet zone).</param>
    /// <param name="quietZone">Number of quiet modules on each side (standard is 4).</param>
    /// <param name="scale">Pixels per module.</param>
    /// <param name="width">Resulting image width in pixels.</param>
    /// <param name="height">Resulting image height in pixels.</param>
    public static byte[] GenerateBgraPixels(
        byte[] modules,
        int side,
        int quietZone,
        int scale,
        out int width,
        out int height)
    {
        if (side <= 0 || scale <= 0)
        {
            width = 0;
            height = 0;
            return [];
        }

        var totalModules = side + quietZone * 2;
        width = totalModules * scale;
        height = totalModules * scale;
        var bytes = new byte[width * height * 4];

        for (var my = 0; my < totalModules; my++)
        {
            for (var mx = 0; mx < totalModules; mx++)
            {
                var isDark = false;
                if (mx >= quietZone && mx < quietZone + side &&
                    my >= quietZone && my < quietZone + side)
                {
                    var qx = mx - quietZone;
                    var qy = my - quietZone;
                    var index = qy * side + qx;
                    if (index < modules.Length)
                    {
                        isDark = modules[index] != 0;
                    }
                }

                // BGRA: white (255, 255, 255, 255) or black (0, 0, 0, 255)
                var color = isDark ? (byte)0 : (byte)255;

                for (var py = 0; py < scale; py++)
                {
                    var y = my * scale + py;
                    var rowOffset = y * width * 4;
                    for (var px = 0; px < scale; px++)
                    {
                        var x = mx * scale + px;
                        var idx = rowOffset + x * 4;
                        bytes[idx + 0] = color; // B
                        bytes[idx + 1] = color; // G
                        bytes[idx + 2] = color; // R
                        bytes[idx + 3] = 255;   // A
                    }
                }
            }
        }

        return bytes;
    }

#if WINDOWS
    /// <summary>
    /// Retrieves the QR matrix from the host's active scan offer, if one is open.
    /// </summary>
    public static unsafe (byte[] modules, uint side)? FetchQrModules(IntPtr host)
    {
        if (host == IntPtr.Zero)
        {
            return null;
        }

        var buffer = new byte[4096];
        fixed (byte* pBuf = buffer)
        {
            var res = Native.oyna_host_scan_offer_qr(host, pBuf, (UIntPtr)buffer.Length, out var side);
            if (res == Native.Ok && side > 0)
            {
                var count = (int)(side * side);
                if (count <= buffer.Length)
                {
                    var modules = new byte[count];
                    Array.Copy(buffer, modules, count);
                    return (modules, side);
                }
            }
        }

        return null;
    }

    /// <summary>
    /// Creates a WinUI <see cref="WriteableBitmap"/> from 32-bit BGRA bytes.
    /// </summary>
    public static WriteableBitmap CreateBitmap(byte[] bgraBytes, int width, int height)
    {
        var bitmap = new WriteableBitmap(width, height);
        using (var stream = bitmap.PixelBuffer.AsStream())
        {
            stream.Write(bgraBytes, 0, bgraBytes.Length);
        }
        bitmap.Invalidate();
        return bitmap;
    }

    /// <summary>
    /// Fetches the QR matrix from the host and renders it as a <see cref="WriteableBitmap"/>
    /// with a 4-module quiet zone.
    /// </summary>
    public static WriteableBitmap? RenderQrFromHost(IntPtr host, int targetSize = 220, int quietZone = DefaultQuietZone)
    {
        var qr = FetchQrModules(host);
        if (qr is null)
        {
            return null;
        }

        var (modules, side) = qr.Value;
        var totalModules = (int)side + quietZone * 2;
        var scale = Math.Max(1, targetSize / totalModules);
        var bgra = GenerateBgraPixels(modules, (int)side, quietZone, scale, out var width, out var height);
        return CreateBitmap(bgra, width, height);
    }
#endif
}
