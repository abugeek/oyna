using System.Runtime.CompilerServices;
using System.Runtime.InteropServices;
using Microsoft.UI.Dispatching;

namespace Oyna.WinUI;

internal sealed class UniversalClipboard
{
    private const uint UnicodeText = 13;
    private readonly object _gate = new();
    private readonly DispatcherQueue _queue = DispatcherQueue.GetForCurrentThread();
    private IntPtr _drop, _hwnd, _host;
    private uint _exclude, _history, _cloud;
    private bool _started, _receiving, _awake, _unlocked, _active;
    private bool _sessionBusy = true;
    private readonly ClipboardPolicy _changes = new();

    // DropCenter's GCHandle roots this instance until oyna_drop_free returns.
    private static UniversalClipboard From(IntPtr data) =>
        ((DropCenter)GCHandle.FromIntPtr(data).Target!).Clipboard;

    internal unsafe void Start(IntPtr drop, IntPtr hwnd, IntPtr data)
    {
        _drop = drop;
        _hwnd = hwnd;
        _exclude = RegisterClipboardFormatW("ExcludeClipboardContentFromMonitorProcessing");
        _history = RegisterClipboardFormatW("CanIncludeInClipboardHistory");
        _cloud = RegisterClipboardFormatW("CanUploadToCloudClipboard");
        if (!SetWindowSubclass(hwnd, &WindowProc, 1, data) ||
            !WTSRegisterSessionNotification(hwnd, 0) || !AddClipboardFormatListener(hwnd) ||
            Native.oyna_drop_clipboard_start(drop, &Local, &Write, (void*)data) != Native.Ok)
        {
            Stop();
            return;
        }
        _started = _awake = true;
        _unlocked = Unlocked();
    }

    internal unsafe void Stop()
    {
        _started = false;
        Update();
        RemoveClipboardFormatListener(_hwnd);
        WTSUnRegisterSessionNotification(_hwnd);
        RemoveWindowSubclass(_hwnd, &WindowProc, 1);
        _drop = IntPtr.Zero;
    }

    internal unsafe bool? Enabled(string keyHex)
    {
        if (!_started || keyHex.Length != 64) return null;
        fixed (byte* key = Convert.FromHexString(keyHex))
        {
            return Native.oyna_drop_universal_clipboard(_drop, key) switch
            {
                0 => false,
                1 => true,
                _ => null,
            };
        }
    }

    internal unsafe bool SetEnabled(string keyHex, bool on)
    {
        if (!_started || keyHex.Length != 64) return false;
        fixed (byte* key = Convert.FromHexString(keyHex))
            return Native.oyna_drop_set_universal_clipboard(_drop, key, on ? 1 : 0) == Native.Ok;
    }

    internal void SetReceiving(bool receiving)
    {
        _receiving = receiving;
        Update();
    }

    internal void SetSessions(IntPtr host, bool busy)
    {
        // StopSharing detaches the host here before freeing it on a worker.
        lock (_gate)
        {
            _host = host;
            _sessionBusy = busy;
        }
        Update();
    }

    private bool SessionFree() => !_sessionBusy && (_host == IntPtr.Zero ||
        (Native.oyna_host_status(_host, out var status) == Native.Ok &&
         status.State == Native.HostRunning && status.Activated == 0));

    private void Update()
    {
        bool active;
        lock (_gate)
        {
            active = _started && ClipboardPolicy.Active(_receiving, _awake, _unlocked, SessionFree());
            if (active && !Unlocked()) active = false;
            if (active == _active) return;
            _changes.Baseline(active ? GetClipboardSequenceNumber() : 0, Environment.TickCount64);
            _active = active && _changes.Seen != 0;
            active = _active;
        }
        if (Native.oyna_drop_clipboard_set_active(_drop, active ? 1 : 0) != Native.Ok)
        {
            lock (_gate) _active = false;
        }
    }

    private static bool Unlocked()
    {
        // WTSSessionInfoEx, current session. On x64 and ARM64 the level-1
        // union starts at byte 8, followed by SessionId, State and SessionFlags.
        if (!WTSQuerySessionInformationW(0, -1, 25, out var info, out var size)) return false;
        try
        {
            return info != 0 && size >= 20 && Marshal.ReadInt32(info) == 1 &&
                Marshal.ReadInt32(info, 12) == 0 && Marshal.ReadInt32(info, 16) == 1;
        }
        finally { WTSFreeMemory(info); }
    }

    [UnmanagedCallersOnly(CallConvs = [typeof(CallConvStdcall)])]
    private static IntPtr WindowProc(IntPtr hwnd, uint message, IntPtr w, IntPtr l, nuint id, IntPtr data)
    {
        try
        {
            var clipboard = From(data);
            switch (message)
            {
                case 0x031D: // WM_CLIPBOARDUPDATE
                    clipboard._queue.TryEnqueue(clipboard.Changed);
                    break;
                case 0x02B1: // WM_WTSSESSION_CHANGE
                    // Always baseline on unlock, even if the lock message was missed.
                    clipboard._unlocked = false;
                    clipboard.Update();
                    if ((int)w is 1 or 3 or 5 or 8 or 15) // connect, logon, unlock, desktop ready
                    {
                        clipboard._unlocked = Unlocked();
                        clipboard.Update();
                    }
                    break;
                case 0x0218 when (int)w is 4 or 6 or 7 or 18: // suspend or resume
                    clipboard._awake = false;
                    clipboard.Update();
                    clipboard._awake = (int)w != 4;
                    clipboard._unlocked = clipboard._awake && Unlocked();
                    clipboard.Update();
                    break;
            }
        }
        catch (Exception) { /* Never unwind through the window procedure. */ }
        return DefSubclassProc(hwnd, message, w, l);
    }

    private void Changed() => ReadChange(0, 0);

    private async void ReadChange(int previous, int retry)
    {
        Update();
        uint token;
        int generation;
        lock (_gate)
        {
            token = GetClipboardSequenceNumber();
            if (!_active) return;
            long now = Environment.TickCount64;
            if (retry == 0 ? !_changes.Observe(token, now) : !_changes.Retry(previous, retry, token, now))
                return;
            generation = _changes.Generation;
        }
        bool read = false;
        byte[]? bytes = null;
        for (int attempt = 0; token != 0 && attempt < 8; attempt++)
        {
            if (attempt != 0) await Task.Delay(10);
            lock (_gate)
            {
                if (!_active || generation != _changes.Generation) return;
            }
            if (!Unlocked() || !SessionFree() || GetClipboardSequenceNumber() != token) break;
            if (!OpenClipboard(_hwnd)) continue;
            try
            {
                if (GetClipboardSequenceNumber() == token)
                {
                    bytes = Read();
                    read = true;
                }
            }
            finally { CloseClipboard(); }
            break;
        }
        Update();
        lock (_gate)
        {
            if (!_active || generation != _changes.Generation) return;
            if (!read || !ClipboardPolicy.Matches(token, GetClipboardSequenceNumber()))
            {
                bytes = null;
                _queue.TryEnqueue(() => ReadChange(generation, retry + 1));
            }
            if (!Unlocked() || !SessionFree()) bytes = null;
        }
        Copied(bytes, token);
    }

    private unsafe void Copied(byte[]? bytes, uint token)
    {
        fixed (byte* text = bytes)
            Native.oyna_drop_clipboard_copied(_drop, text, (nuint)(bytes?.Length ?? 0), token);
    }

    private unsafe byte[]? Read()
    {
        if (_exclude == 0 || _history == 0 || _cloud == 0) return null;
        int? history = 1, cloud = 1;
        bool text = false, excluded = false;
        uint format = 0;
        while ((format = EnumClipboardFormats(format)) != 0)
        {
            if (format == _exclude) excluded = true;
            if (format == _history) history = Flag(format);
            if (format == _cloud) cloud = Flag(format);
            if (format == UnicodeText) text = true;
        }
        if (Marshal.GetLastPInvokeError() != 0 || !text || !ClipboardPolicy.MayRead(excluded, history, cloud))
            return null;

        var handle = GetClipboardData(UnicodeText);
        if (handle == 0) return null;
        var units = GlobalSize(handle) / 2;
        var ptr = GlobalLock(handle);
        if (ptr == 0) return null;
        try
        {
            int count = units > ClipboardPolicy.Limit ? ClipboardPolicy.Limit + 1 : (int)units;
            return ClipboardPolicy.Encode(new ReadOnlySpan<char>((void*)ptr, count));
        }
        finally { GlobalUnlock(handle); }
    }

    private static int? Flag(uint format)
    {
        var handle = GetClipboardData(format);
        if (handle == 0 || GlobalSize(handle) < 4) return null;
        var ptr = GlobalLock(handle);
        if (ptr == 0) return null;
        try { return Marshal.ReadInt32(ptr); }
        finally { GlobalUnlock(handle); }
    }

    [UnmanagedCallersOnly(CallConvs = [typeof(CallConvCdecl)])]
    private static unsafe int Local(void* data, ulong* token, ulong* age)
    {
        *token = *age = 0;
        try
        {
            var c = From((IntPtr)data);
            lock (c._gate)
            {
                *token = GetClipboardSequenceNumber();
                if (!c._active || !c.SessionFree() || !Unlocked()) return 0;
                if (!ClipboardPolicy.Matches(*token, c._changes.Seen)) return 0;
                *age = (ulong)(Environment.TickCount64 - c._changes.ChangedAt);
                return 1;
            }
        }
        catch (Exception) { return 0; }
    }

    [UnmanagedCallersOnly(CallConvs = [typeof(CallConvCdecl)])]
    private static unsafe int Write(void* data, byte* text, nuint len, ulong expected, byte* sourceKey)
    {
        try
        {
            if (text == null || len == 0 || len > ClipboardPolicy.Limit) return 0;
            var bytes = new ReadOnlySpan<byte>(text, (int)len);
            if (bytes.Contains((byte)0)) return 0;
            var clipboard = From((IntPtr)data);
            int generation;
            lock (clipboard._gate)
            {
                if (!clipboard._active) return 0;
                generation = clipboard._changes.Generation;
            }
            return clipboard.WriteText(ClipboardPolicy.Utf8.GetString(bytes), expected, generation);
        }
        catch (Exception) { return 0; }
    }

    private unsafe int WriteText(string text, ulong expected, int generation)
    {
        var handle = GlobalAlloc(2, (nuint)((text.Length + 1) * 2)); // GMEM_MOVEABLE
        if (handle == 0) return 0;
        try
        {
            var ptr = GlobalLock(handle);
            if (ptr == 0) return 0;
            try
            {
                text.AsSpan().CopyTo(new Span<char>((void*)ptr, text.Length));
                Marshal.WriteInt16(ptr, text.Length * 2, 0);
            }
            finally { GlobalUnlock(handle); }

            for (int attempt = 0; attempt < 8; attempt++)
            {
                if (attempt != 0) Thread.Sleep(10);
                if (!OpenClipboard(_hwnd)) continue;
                bool writing = false;
                try
                {
                    lock (_gate)
                    {
                        if (!_active || !SessionFree() || !Unlocked()) return 0;
                        writing = _changes.TryBeginWrite(generation, expected, GetClipboardSequenceNumber());
                    }
                    // EmptyClipboard can synchronously message our UI thread.
                    if (!writing || generation != _changes.Generation || !EmptyClipboard()) return 0;
                    if (SetClipboardData(UnicodeText, handle) == 0) return 0;
                    handle = 0; // Windows owns the allocation now.
                    return 1;
                }
                finally
                {
                    CloseClipboard();
                    if (writing)
                    {
                        lock (_gate)
                        {
                            // Closing can add formats. Another app may already own the new token.
                            uint token = GetClipboardSequenceNumber();
                            _changes.FinishWrite(token, _active && GetClipboardOwner() == _hwnd);
                        }
                        _queue.TryEnqueue(Changed);
                    }
                }
            }
            return 0;
        }
        finally { if (handle != 0) GlobalFree(handle); }
    }

    [DllImport("comctl32.dll")]
    private static extern unsafe bool SetWindowSubclass(IntPtr hwnd,
        delegate* unmanaged[Stdcall]<IntPtr, uint, IntPtr, IntPtr, nuint, IntPtr, IntPtr> proc, nuint id, IntPtr data);
    [DllImport("comctl32.dll")]
    private static extern unsafe bool RemoveWindowSubclass(IntPtr hwnd,
        delegate* unmanaged[Stdcall]<IntPtr, uint, IntPtr, IntPtr, nuint, IntPtr, IntPtr> proc, nuint id);
    [DllImport("comctl32.dll")]
    private static extern IntPtr DefSubclassProc(IntPtr hwnd, uint msg, IntPtr w, IntPtr l);
    [DllImport("wtsapi32.dll")] private static extern bool WTSRegisterSessionNotification(IntPtr hwnd, uint flags);
    [DllImport("wtsapi32.dll")] private static extern bool WTSUnRegisterSessionNotification(IntPtr hwnd);
    [DllImport("wtsapi32.dll")] private static extern bool WTSQuerySessionInformationW(IntPtr server, int session, int kind, out IntPtr info, out uint size);
    [DllImport("wtsapi32.dll")] private static extern void WTSFreeMemory(IntPtr info);
    [DllImport("user32.dll")] private static extern bool AddClipboardFormatListener(IntPtr hwnd);
    [DllImport("user32.dll")] private static extern bool RemoveClipboardFormatListener(IntPtr hwnd);
    [DllImport("user32.dll", CharSet = CharSet.Unicode, ExactSpelling = true)]
    private static extern uint RegisterClipboardFormatW(string name);
    [DllImport("user32.dll", SetLastError = true)] private static extern uint EnumClipboardFormats(uint format);
    [DllImport("user32.dll")] private static extern uint GetClipboardSequenceNumber();
    [DllImport("user32.dll")] private static extern IntPtr GetClipboardOwner();
    [DllImport("user32.dll")] private static extern bool OpenClipboard(IntPtr hwnd);
    [DllImport("user32.dll")] private static extern bool CloseClipboard();
    [DllImport("user32.dll")] private static extern bool EmptyClipboard();
    [DllImport("user32.dll")] private static extern IntPtr GetClipboardData(uint format);
    [DllImport("user32.dll")] private static extern IntPtr SetClipboardData(uint format, IntPtr handle);
    [DllImport("kernel32.dll")] private static extern IntPtr GlobalAlloc(uint flags, nuint bytes);
    [DllImport("kernel32.dll")] private static extern IntPtr GlobalFree(IntPtr handle);
    [DllImport("kernel32.dll")] private static extern IntPtr GlobalLock(IntPtr handle);
    [DllImport("kernel32.dll")] private static extern bool GlobalUnlock(IntPtr handle);
    [DllImport("kernel32.dll")] private static extern nuint GlobalSize(IntPtr handle);
}
