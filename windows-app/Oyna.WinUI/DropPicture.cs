using System.Runtime.InteropServices.WindowsRuntime;
using Windows.Foundation;
using Windows.Graphics.Imaging;
using Windows.Storage;
using Windows.Storage.FileProperties;
using Windows.Storage.Streams;

namespace Oyna.WinUI;

/// <summary>
/// What a file looks like in the hand: the picture itself, or what Explorer
/// shows for it. Pixels as in <see cref="DropPixels"/>.
/// </summary>
internal sealed record DropPicture(byte[] Pixels, uint Width, uint Height)
{
    private const uint ShownSide = 1600;
    private const uint PreviewSide = 640;

    /// <summary>16 by 16 colours for the other screen.</summary>
    internal byte[] Grid { get; private init; } = [];

    /// <summary>A JPEG of at most 64 KiB, or empty.</summary>
    internal byte[] Preview { get; private init; } = [];

    /// <summary>For sending. Null when the file can't be read.</summary>
    internal static async Task<DropPicture?> OfFileAsync(string path)
    {
        try
        {
            var picture = await LoadAsync(path, ShownSide);
            return picture with
            {
                Grid = DropPixels.Grid(picture.Pixels, (int)picture.Width, (int)picture.Height),
                Preview = await JpegAsync(picture),
            };
        }
        catch (Exception error)
        {
            Log.Write("drop", $"no picture of the file: {error.Message}");
            return null;
        }
    }

    /// <summary>The finished file, once it is here.</summary>
    internal static async Task<DropPicture?> OfSavedAsync(string path)
    {
        try
        {
            return await LoadAsync(path, ShownSide);
        }
        catch (Exception error)
        {
            Log.Write("drop", $"no picture of the saved file: {error.Message}");
            return null;
        }
    }

    /// <summary>A preview from the other device. Reads no more pixels than are shown.</summary>
    internal static async Task<DropPicture?> OfJpegAsync(byte[] jpeg)
    {
        try
        {
            using var stream = new InMemoryRandomAccessStream();
            await stream.WriteAsync(jpeg.AsBuffer());
            stream.Seek(0);
            return await DecodeAsync(stream, PreviewSide);
        }
        catch (Exception error)
        {
            Log.Write("drop", $"a preview could not be read: {error.Message}");
            return null;
        }
    }

    private static async Task<DropPicture> LoadAsync(string path, uint side)
    {
        try
        {
            using var stream = await FileRandomAccessStream.OpenAsync(path, FileAccessMode.Read);
            return await DecodeAsync(stream, side);
        }
        catch (Exception error)
        {
            Log.Write("drop", $"not a photo Windows can open: {error.Message}");
        }
        var file = await StorageFile.GetFileFromPathAsync(path);
        using var thumbnail = await file.GetThumbnailAsync(ThumbnailMode.SingleItem, 512, ThumbnailOptions.ResizeThumbnail);
        return await DecodeAsync(thumbnail, side);
    }

    private static async Task<DropPicture> DecodeAsync(IRandomAccessStream stream, uint side)
    {
        var decoder = await BitmapDecoder.CreateAsync(stream);
        // The photo may lie on its side in the file; the pixels come upright.
        var turned = decoder.PixelWidth != decoder.OrientedPixelWidth;
        var (width, height) = DropPixels.Fit(decoder.PixelWidth, decoder.PixelHeight, side);
        var pixels = await decoder.GetPixelDataAsync(
            BitmapPixelFormat.Bgra8,
            BitmapAlphaMode.Premultiplied,
            new BitmapTransform
            {
                ScaledWidth = width,
                ScaledHeight = height,
                InterpolationMode = BitmapInterpolationMode.Fant,
            },
            ExifOrientationMode.RespectExifOrientation,
            ColorManagementMode.ColorManageToSRgb);
        var bytes = pixels.DetachPixelData();
        DropPixels.OnWhite(bytes);
        return turned ? new DropPicture(bytes, height, width) : new DropPicture(bytes, width, height);
    }

    private static async Task<byte[]> JpegAsync(DropPicture picture)
    {
        foreach (var (side, quality) in new[] { (640u, 0.75f), (640u, 0.5f), (480u, 0.5f), (320u, 0.4f) })
        {
            using var stream = new InMemoryRandomAccessStream();
            var options = new BitmapPropertySet
            {
                { "ImageQuality", new BitmapTypedValue(quality, PropertyType.Single) },
            };
            var encoder = await BitmapEncoder.CreateAsync(BitmapEncoder.JpegEncoderId, stream, options);
            encoder.SetPixelData(
                BitmapPixelFormat.Bgra8, BitmapAlphaMode.Ignore, picture.Width, picture.Height, 96, 96, picture.Pixels);
            var (width, height) = DropPixels.Fit(picture.Width, picture.Height, side);
            encoder.BitmapTransform.ScaledWidth = width;
            encoder.BitmapTransform.ScaledHeight = height;
            encoder.BitmapTransform.InterpolationMode = BitmapInterpolationMode.Fant;
            await encoder.FlushAsync();
            if (stream.Size is > 0 and <= Native.DropPreviewLimit)
            {
                var jpeg = new byte[stream.Size];
                stream.Seek(0);
                await stream.ReadAsync(jpeg.AsBuffer(), (uint)jpeg.Length, InputStreamOptions.None);
                return jpeg;
            }
        }
        return [];
    }
}
