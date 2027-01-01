using System.Runtime.InteropServices;

namespace Oyna.WinUI;

/// <summary>
/// ABI 24: Drop and the moment it draws. What each call does is written once,
/// in <c>oyna_win_ffi.h</c>.
/// </summary>
internal static unsafe partial class Native
{
    internal const int DropOff = 0;
    internal const int DropKnown = 1;

    internal const byte DropPeerMine = 0;
    internal const int DropGridSide = 16;
    internal const int DropPreviewLimit = 64 * 1024;
    internal const int DropPhotoLimit = 4096;

    internal const int DropActNear = 0;
    internal const int DropActApart = 1;
    internal const int DropActSend = 2;
    internal const int DropActOffered = 3;
    internal const int DropActReceived = 4;
    internal const int DropActSaved = 5;
    internal const int DropActFailed = 6;

    internal const int DropTouchDown = 0;
    internal const int DropTouchMove = 1;
    internal const int DropTouchUp = 2;
    internal const int DropTouchCancel = 3;

    /// <summary>on_event: (user_data, event), on a Rust thread.</summary>
    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern IntPtr oyna_drop_start(
        IntPtr identity,
        [MarshalAs(UnmanagedType.LPUTF8Str)] string folder,
        delegate* unmanaged[Cdecl]<void*, DropEventData*, void> callback,
        void* userData,
        out int error);

    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern void oyna_drop_free(IntPtr drop);

    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern int oyna_drop_set_receiving(IntPtr drop, int receiving);

    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern int oyna_drop_clipboard_start(
        IntPtr drop,
        delegate* unmanaged[Cdecl]<void*, ulong*, ulong*, int> local,
        delegate* unmanaged[Cdecl]<void*, byte*, nuint, ulong, byte*, int> write,
        void* userData);

    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern int oyna_drop_clipboard_set_active(IntPtr drop, int active);

    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern int oyna_drop_clipboard_copied(IntPtr drop, byte* text, nuint len, ulong token);

    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern int oyna_drop_universal_clipboard(IntPtr drop, byte* key);

    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern int oyna_drop_set_universal_clipboard(IntPtr drop, byte* key, int on);

    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern int oyna_drop_refresh(IntPtr drop);

    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern int oyna_drop_ready_at(
        IntPtr drop, uint index, byte* key, byte* name, nuint capacity, out byte kind, out byte platform);

    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern int oyna_drop_answer(IntPtr drop, ulong id, int accept);

    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern int oyna_drop_cancel(IntPtr drop, ulong id);

    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern int oyna_drop_send_start(IntPtr drop, byte* key, out ulong id);

    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern int oyna_drop_send_near(IntPtr drop, ulong id, int content, ushort count, byte* grid);

    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern int oyna_drop_send_moved(IntPtr drop, ulong id, float through, float offset, float speed);

    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern int oyna_drop_send_preview(IntPtr drop, ulong id, byte* jpeg, nuint length);

    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern int oyna_drop_send_files(IntPtr drop, ulong id, IntPtr* paths, uint count);

    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern int oyna_drop_send_show(IntPtr drop, ulong id, ushort port);

    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern int oyna_drop_send_cancel(IntPtr drop, ulong id);

    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern int oyna_drop_seek(IntPtr drop);

    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern int oyna_drop_heard(IntPtr drop, byte* uuid, short dbm);

    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern int oyna_drop_nearest(IntPtr drop, byte* key);

    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern float oyna_drop_unit_mm();

    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern IntPtr oyna_drop_stage_new(int side, int calm, out int error);

    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern void oyna_drop_stage_free(IntPtr stage);

    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern IntPtr oyna_drop_stage_swap_chain(IntPtr stage);

    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern int oyna_drop_stage_resize(IntPtr stage, float width, float height, float scale, float unit);

    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern int oyna_drop_stage_photo(IntPtr stage, byte* bgra, uint width, uint height);

    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern int oyna_drop_stage_touch(IntPtr stage, int action, float x, float y, float time);

    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern int oyna_drop_stage_act(IntPtr stage, int act, float value);

    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern int oyna_drop_stage_moved(IntPtr stage, float through, float offset, float speed);

    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern int oyna_drop_stage_frame(IntPtr stage, float seconds, out DropFrame frame);
}

/// <summary>OynaDropEvent; the strings and bytes are gone once the callback returns.</summary>
[StructLayout(LayoutKind.Sequential)]
internal unsafe struct DropEventData
{
    public ulong Id;
    public ulong Done;
    public ulong Total;
    public byte* PeerKey;
    public byte* PeerName;
    public byte* Text;
    public byte* Data;
    public nuint DataLength;
    public DropEventKind Kind;
    public int Value;
    public float Through;
    public float Offset;
    public float Speed;
    public ushort Count;
    public ushort Port;
    public byte PeerKind;
    public byte Ask;
    public byte Risky;
    public fixed byte Reserved[5];
}

internal enum DropEventKind
{
    Ready = 1,
    // To this PC.
    Near = 10,
    Gone = 11,
    Moved = 12,
    Preview = 13,
    Offer = 14,
    Progress = 15,
    Saved = 16,
    Show = 17,
    Open = 18,
    Ended = 19,
    // From this PC.
    Connected = 30,
    Accepted = 31,
    Sending = 32,
    Sent = 33,
    Failed = 34,
}

/// <summary>OYNA_DROP_END_*</summary>
internal enum DropEnd
{
    SenderCancelled = 0,
    Declined = 1,
    NoAnswer = 2,
    Refused = 3,
    Failed = 4,
}

/// <summary>OYNA_DROP_FAIL_*</summary>
internal enum DropFailure
{
    Unreachable = 0,
    BadFiles = 1,
    Cancelled = 2,
    Declined = 3,
    NotAllowed = 4,
    Busy = 5,
    TooLarge = 6,
    NoSpace = 7,
    Stopped = 8,
}

internal enum DropSide
{
    Sender = 0,
    Receiver = 1,
}

internal enum DropPhase
{
    Apart = 0,
    Together = 1,
    Held = 2,
    Flying = 3,
    Landed = 4,
}

[Flags]
internal enum DropCues : uint
{
    Meet = 1 << 1,
    Send = 1 << 4,
    Land = 1 << 5,
    Saved = 1 << 6,
    Back = 1 << 7,
}

[StructLayout(LayoutKind.Sequential)]
internal struct DropFrame
{
    public DropPhase Phase;
    public DropCues Cues;
    public float Through;
    public float Offset;
    public float Speed;
    public byte Moved;
    public byte WouldSend;
    public byte Still;
    public byte Reserved;
}
