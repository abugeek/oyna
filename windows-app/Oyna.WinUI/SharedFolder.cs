using Microsoft.Win32.SafeHandles;
using System.Runtime.InteropServices;
using System.Text;

namespace Oyna.WinUI;

internal static class SharedFolder
{
    // Open the reparse point itself. Validate identity and containment on the
    // handle from which we read, keeping the parent open without delete sharing.
    private static SafeFileHandle Open(string path, bool directory)
    {
        var file = CreateFileW(path, 0x80000000, 1, IntPtr.Zero, 3,
            0x00200000u | (directory ? 0x02000000u : 0), IntPtr.Zero);
        if (file.IsInvalid) { file.Dispose(); throw new IOException(); }
        return file;
    }

    private static string FinalName(SafeFileHandle file)
    {
        var name = new StringBuilder(32768);
        var n = GetFinalPathNameByHandleW(file, name, (uint)name.Capacity, 0);
        if (n == 0 || n >= name.Capacity) throw new IOException();
        return name.ToString();
    }

    internal static List<(string Name, byte[] Data)> Load(string folder, CancellationToken token)
    {
        var output = new List<(string, byte[])>();
        using var root = Open(folder, true);
        if (!GetFileInformationByHandle(root, out var info) || (info.Attributes & 0x410) != 0x10) throw new IOException();
        string parent = Path.TrimEndingDirectorySeparator(FinalName(root));
        int total = 0, scanned = 0;
        var options = new EnumerationOptions {
            AttributesToSkip = FileAttributes.Hidden | FileAttributes.System | FileAttributes.ReparsePoint,
            RecurseSubdirectories = false, IgnoreInaccessible = false
        };
        foreach (var path in Directory.EnumerateFiles(folder, "*", options))
        {
            token.ThrowIfCancellationRequested();
            if (++scanned > 1024) throw new IOException();
            var name = Path.GetFileName(path);
            if (name.StartsWith('.')) continue;
            using var handle = Open(path, false);
            if (!GetFileInformationByHandle(handle, out var child) || child.Links != 1 ||
                (child.Attributes & 0x416) != 0 || !string.Equals(FinalName(handle),
                    Path.Combine(parent, name), StringComparison.Ordinal)) throw new IOException();
            using var file = new FileStream(handle, FileAccess.Read);
            if (file.Length > 8388608 || total + file.Length > 16777216 || output.Count == 32)
                throw new IOException();
            var data = new byte[(int)file.Length];
            file.ReadExactly(data);
            total += data.Length;
            output.Add((name, data));
        }
        if (output.Count == 0) throw new IOException();
        return output;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct Info
    {
        internal uint Attributes;
        internal System.Runtime.InteropServices.ComTypes.FILETIME Created, Accessed, Written;
        internal uint Volume, SizeHigh, SizeLow, Links, IndexHigh, IndexLow;
    }
    [DllImport("kernel32.dll", CharSet = CharSet.Unicode, ExactSpelling = true)]
    private static extern SafeFileHandle CreateFileW(string file, uint access, uint share, IntPtr security,
        uint disposition, uint flags, IntPtr template);
    [DllImport("kernel32.dll", CharSet = CharSet.Unicode, ExactSpelling = true)]
    private static extern uint GetFinalPathNameByHandleW(SafeFileHandle file, StringBuilder path, uint length, uint flags);
    [DllImport("kernel32.dll")]
    private static extern bool GetFileInformationByHandle(SafeFileHandle file, out Info info);
}
