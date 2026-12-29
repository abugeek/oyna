using System.Diagnostics;
using System.Runtime.InteropServices;
using Windows.Graphics.Capture;
using Windows.Graphics.DirectX;
using Windows.Graphics.DirectX.Direct3D11;
using Windows.Graphics.Imaging;
using WinRT;

namespace Oyna.WinUI;

/// Only local top-level application windows. A closed capture item is never replaced.
internal sealed record SharedWindow(IntPtr Handle, int ProcessId, string Title)
{
    internal static IEnumerable<SharedWindow> Choices()
    {
        foreach (var process in Process.GetProcesses())
        {
            using (process)
            {
                SharedWindow? window = null;
                try
                {
                    if (process.Id != Environment.ProcessId && process.MainWindowHandle != IntPtr.Zero &&
                        !string.IsNullOrWhiteSpace(process.MainWindowTitle))
                        window = new(process.MainWindowHandle, process.Id, process.MainWindowTitle);
                }
                catch (InvalidOperationException) { continue; }
                if (window != null && window.Visible()) yield return window;
            }
        }
    }

    private bool Visible()
    {
        GetWindowThreadProcessId(Handle, out var pid);
        if (pid != ProcessId || !IsWindowVisible(Handle) || IsIconic(Handle)) return false;
        var desktop = OpenInputDesktop(0, false, 1);
        if (desktop == IntPtr.Zero) return false;
        try
        {
            var name = new System.Text.StringBuilder(256);
            return GetUserObjectInformationW(desktop, 2, name, 512, out _) &&
                name.ToString().Equals("Default", StringComparison.OrdinalIgnoreCase);
        }
        finally { CloseDesktop(desktop); }
    }

    private GraphicsCaptureItem Item()
    {
        const string type = "Windows.Graphics.Capture.GraphicsCaptureItem";
        Guid interop = new("3628E81B-3CAC-4C60-B7F4-23CE0E0C3356");
        Guid iid = new("79C3F95B-31F7-4EC2-A464-632EF5D30760");
        Marshal.ThrowExceptionForHR(WindowsCreateString(type, type.Length, out var name));
        IntPtr factory = IntPtr.Zero, item = IntPtr.Zero;
        try
        {
            Marshal.ThrowExceptionForHR(RoGetActivationFactory(name, ref interop, out factory));
            // IGraphicsCaptureItemInterop inherits IUnknown. Method 3 is CreateForWindow.
            var create = Marshal.GetDelegateForFunctionPointer<CreateForWindow>(
                Marshal.ReadIntPtr(Marshal.ReadIntPtr(factory), 3 * IntPtr.Size));
            Marshal.ThrowExceptionForHR(create(factory, Handle, ref iid, out item));
            return MarshalInterface<GraphicsCaptureItem>.FromAbi(item);
        }
        finally
        {
            if (item != IntPtr.Zero) Marshal.Release(item);
            if (factory != IntPtr.Zero) Marshal.Release(factory);
            WindowsDeleteString(name);
        }
    }

    private static IDirect3DDevice Device()
    {
        Guid iid = new("54EC77FA-1377-44E6-8C32-88FD5F44C84C");
        IntPtr dxgi = IntPtr.Zero, interop = IntPtr.Zero;
        Marshal.ThrowExceptionForHR(D3D11CreateDevice(IntPtr.Zero, 1, IntPtr.Zero, 32, IntPtr.Zero, 0, 7,
            out var device, out _, out var context));
        try
        {
            Marshal.ThrowExceptionForHR(Marshal.QueryInterface(device, ref iid, out dxgi));
            Marshal.ThrowExceptionForHR(CreateDirect3D11DeviceFromDXGIDevice(dxgi, out interop));
            return MarshalInterface<IDirect3DDevice>.FromAbi(interop);
        }
        finally
        {
            if (interop != IntPtr.Zero) Marshal.Release(interop);
            if (dxgi != IntPtr.Zero) Marshal.Release(dxgi);
            Marshal.Release(device);
            Marshal.Release(context);
        }
    }

    // The COM pointer is valid only inside the read lock. Only the reduced
    // sample leaves this method, never a span over the capture surface.
    private static unsafe byte[] Sample(SoftwareBitmap bitmap, SharedPixels sampler)
    {
        if (bitmap.BitmapPixelFormat != BitmapPixelFormat.Bgra8) throw new InvalidOperationException();
        using var buffer = bitmap.LockBuffer(BitmapBufferAccessMode.Read);
        var plane = buffer.GetPlaneDescription(0);
        using var reference = buffer.CreateReference();
        var access = reference.As<IMemoryBufferByteAccess>();
        access.GetBuffer(out var source, out var capacity);
        if (source is null || plane.StartIndex < 0 || plane.StartIndex > capacity ||
            plane.Width != bitmap.PixelWidth || plane.Height != bitmap.PixelHeight)
            throw new InvalidOperationException();
        var pixels = new ReadOnlySpan<byte>(source, checked((int)capacity));
        return sampler.Sample(pixels[plane.StartIndex..], plane.Stride);
    }

    internal async Task RunAsync(byte mode, int region, Func<byte[], int> publish, CancellationToken token)
    {
        if (!OperatingSystem.IsWindowsVersionAtLeast(10, 0, 19041) || !Visible()) throw new InvalidOperationException();
        var item = Item();
        using var device = Device();
        var size = item.Size;
        var sampler = new SharedPixels(size.Width, size.Height, mode == 2, region);
        using var pool = Direct3D11CaptureFramePool.CreateFreeThreaded(device,
            DirectXPixelFormat.B8G8R8A8UIntNormalized, 2, size);
        using var session = pool.CreateCaptureSession(item);
        using var closed = CancellationTokenSource.CreateLinkedTokenSource(token);
        void End(GraphicsCaptureItem _, object args) => closed.Cancel();
        item.Closed += End;
        try
        {
            session.IsCursorCaptureEnabled = false;
            session.StartCapture();
            long last = Environment.TickCount64;
            while (Visible())
            {
                await Task.Delay(mode == 2 ? 650 : 1500, closed.Token).ConfigureAwait(false);
                using var frame = pool.TryGetNextFrame();
                if (frame == null)
                {
                    if (Environment.TickCount64 - last > 6000) break;
                    continue;
                }
                last = Environment.TickCount64;
                if (frame.ContentSize.Width != size.Width || frame.ContentSize.Height != size.Height) break;
                using var bitmap = await SoftwareBitmap.CreateCopyFromSurfaceAsync(frame.Surface);
                if (bitmap.PixelWidth != size.Width || bitmap.PixelHeight != size.Height) break;
                var pixels = Sample(bitmap, sampler);
                closed.Token.ThrowIfCancellationRequested();
                if (!Visible()) break;
                int result = publish(pixels);
                if (result == 2) return;
                if (result < 0) break;
            }
            throw new InvalidOperationException();
        }
        finally { item.Closed -= End; }
    }

    [UnmanagedFunctionPointer(CallingConvention.StdCall)]
    private delegate int CreateForWindow(IntPtr factory, IntPtr hwnd, ref Guid iid, out IntPtr item);
    [DllImport("combase.dll", CharSet = CharSet.Unicode, ExactSpelling = true)]
    private static extern int WindowsCreateString(string text, int length, out IntPtr result);
    [DllImport("combase.dll")] private static extern int WindowsDeleteString(IntPtr name);
    [DllImport("combase.dll")] private static extern int RoGetActivationFactory(IntPtr name, ref Guid iid, out IntPtr factory);
    [DllImport("d3d11.dll")] private static extern int D3D11CreateDevice(IntPtr adapter, int driver, IntPtr software,
        uint flags, IntPtr levels, uint count, uint sdk, out IntPtr device, out uint level, out IntPtr context);
    [DllImport("d3d11.dll")] private static extern int CreateDirect3D11DeviceFromDXGIDevice(IntPtr device, out IntPtr result);
    [DllImport("user32.dll")] private static extern uint GetWindowThreadProcessId(IntPtr window, out uint pid);
    [DllImport("user32.dll")] private static extern bool IsWindowVisible(IntPtr window);
    [DllImport("user32.dll")] private static extern bool IsIconic(IntPtr window);
    [DllImport("user32.dll")] private static extern IntPtr OpenInputDesktop(uint flags, bool inherit, uint rights);
    [DllImport("user32.dll", CharSet = CharSet.Unicode, ExactSpelling = true)]
    private static extern bool GetUserObjectInformationW(IntPtr desktop, int field, System.Text.StringBuilder name,
        int bytes, out int required);
    [DllImport("user32.dll")] private static extern bool CloseDesktop(IntPtr desktop);
}
