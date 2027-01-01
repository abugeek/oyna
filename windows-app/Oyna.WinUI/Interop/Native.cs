using System.Runtime.CompilerServices;
using System.Runtime.InteropServices;

namespace Oyna.WinUI;

/// <summary>
/// The C ABI in <c>crates/oyna-win-ffi/include/oyna_win_ffi.h</c>.
/// Nothing here speaks OYN1: discovery, identity, sessions and the native
/// presenter are all in Rust. The layout tests in
/// <c>crates/oyna-win-ffi/tests/header_layout.rs</c> pin the structs.
/// </summary>
internal static unsafe partial class Native
{
    internal const string Dll = "oyna_win_ffi";

    internal const uint AbiVersionExpected = 27;

    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern byte oyna_output_preset(byte code);
    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern int oyna_drop_shared([MarshalAs(UnmanagedType.LPUTF8Str)] string peer, byte mode,
        [MarshalAs(UnmanagedType.LPUTF8Str)] string item, [In, Out] byte[] buffer, int length);
    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern byte oyna_drop_claim(ulong id);
    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern void oyna_session_mark(IntPtr session, byte kind, uint point);
    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern void oyna_enable_marks(byte on);
    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern ulong oyna_take_mark();

    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern int oyna_drop_command([MarshalAs(UnmanagedType.LPUTF8Str)] string json);
    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern IntPtr oyna_drop_next();
    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern void oyna_drop_release(IntPtr json);
    internal const ushort DefaultPort = 5901;

    internal const int Ok = 0;
    internal const int ErrorInvalidArgument = 1;
    internal const int ErrorNotAvailable = 2;
    internal const int ErrorNotConnected = 3;
    internal const int ErrorInternal = 4;

    internal const int StateConnecting = 1;
    internal const int StateStreaming = 2;
    internal const int StateClosed = 3;
    internal const int StateFailed = 4;
    internal const int StateResuming = 5;

    internal const int AuthPlain = 0;
    internal const int AuthDevice = 1;
    internal const int AuthOneOff = 2;
    internal const int AuthPinned = 3;

    internal const byte TransportTcp = 0;
    internal const byte TransportUdp = 1;

    internal const byte CodecH264 = 1;
    internal const byte CodecHevc = 2;
    internal const byte CodecAv1 = 3;
    internal const byte CodecMaskAll = 7;

    internal const byte MouseMove = 0;
    internal const byte MouseDown = 1;
    internal const byte MouseUp = 2;
    internal const byte MouseScroll = 3;
    internal const byte MouseRelative = 4;

    internal const int PairingPaired = 0;
    internal const int PairingFailed = 1;
    internal const int PairingDeclined = 2;
    internal const int PairingPairedOnce = 3;
    internal const int PairingPairedMine = 4;
    internal const int HostStopped = 0;
    internal const int HostRunning = 1;
    internal const int HostFailed = 2;
    internal const int HostStopping = 3;

    internal const int PairAccept = 0;
    internal const int PairReject = 1;
    internal const int PairEnterCode = 2;
    internal const int PairAcceptOnce = 3;
    internal const int PairAcceptMine = 4;

    // ABI 6/14: the host's prompts shown by this app (oyna_host_set_prompt_callbacks).
    internal const int PromptConsent = 0;
    internal const int PromptPairing = 1;
    internal const int PromptRemember = 2; // ABI 17: peer = address; Yes remembers it
    internal const int PromptFiles = 3;    // ABI 17: digits = the file list; Yes receives
    internal const int PromptDeny = 0;
    internal const int PromptViewOnly = 1;
    internal const int PromptControl = 2;
    internal const int PromptNo = 0;
    internal const int PromptYes = 1;
    internal const int PromptOnce = 2;
    internal const int PromptMine = 3;

    // ABI 14: device tiers and 4-bit permission mask.
    internal const byte DeviceKindPersonal = 0;
    internal const byte DeviceKindSaved = 1;
    internal const byte PermView = 1;
    internal const byte PermControl = 2;
    internal const byte PermClipboard = 4;
    internal const byte PermFiles = 8;
    internal const byte PermAllPersonal = 15;
    internal const byte PermSavedDefault = 3;

    // ABI 11: match the viewer's screen (Phase 3 plan 11 M2).
    internal const byte MatchScreenOff = 0;
    internal const byte MatchScreenViewer = 1;
    internal const byte MatchScreenDefault = 2;

    // ABI 9: the session's Desk/Game mode (Phase 3 plan 02 M3). "Auto" is not a
    // mode but the absence of a pin, so it has no constant of its own.
    internal const int ModeDesk = 0;
    internal const int ModeGame = 1;
    internal const int ModeSourceManual = 0;
    internal const int ModeSourceController = 1;
    internal const int ModeSourceFullscreen = 2;
    internal const int ModeSourceAuto = 3;

    // ABI 12: what the person chose for relative mouse, for oyna_auto_relative
    // (Phase 3 plan 07 M6). ManualAuto means they have not touched it, so the
    // host's cursor capture and the session mode decide.
    internal const int RelativeManualAuto = -1;
    internal const int RelativeManualOff = 0;
    internal const int RelativeManualOn = 1;

    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern uint oyna_win_ffi_abi_version();

    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern IntPtr oyna_last_error_message();

    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern int oyna_win_ffi_init([MarshalAs(UnmanagedType.LPUTF8Str)] string logDir);

    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern IntPtr oyna_discovery_start(IntPtr callback, void* userData, out int error);

    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern void oyna_discovery_stop(IntPtr discovery);

    /// <summary>ABI 11: 1 when the virtual display driver is installed.</summary>
    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern int oyna_virtual_display_available();

    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern IntPtr oyna_host_start(HostConfig* config, out int error);

    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern void oyna_host_stop(IntPtr host);

    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern void oyna_host_free(IntPtr host);

    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern int oyna_host_status(IntPtr host, out HostStatus status);

    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern int oyna_host_controller_driver_detail(
        IntPtr host, byte[] buffer, UIntPtr capacity);

    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern int oyna_host_allow_pairing(IntPtr host);

    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern int oyna_host_close_pairing(IntPtr host);

    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern int oyna_host_scan_offer_qr(
        IntPtr host, byte* buffer, UIntPtr capacity, out uint side);

    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern int oyna_host_trusted(IntPtr host, out uint count);

    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern int oyna_host_ack_files(IntPtr host);

    /// <summary>ABI 18: files from this PC to the device connected now.</summary>
    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern int oyna_host_send_files(
        IntPtr host, IntPtr* paths, uint count, byte* nameBuffer, UIntPtr nameCapacity);

    /// <summary>ABI 18: how the last transfer from this PC ended, once (<see cref="SendNone"/> when nothing new).</summary>
    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern int oyna_host_send_result(
        IntPtr host, byte* buffer, UIntPtr capacity, out int state);

    internal const int SendNone = 0;
    internal const int SendDelivered = 1;
    internal const int SendNotDelivered = 2;

    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern int oyna_host_error(IntPtr host, byte* buffer, UIntPtr capacity);

    /// <summary>ABI 16: the viewer on this PC now, by name; empty when no one is.</summary>
    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern int oyna_host_viewer_name(IntPtr host, byte* buffer, UIntPtr capacity);

    /// <summary>ABI 16: empties the list of past sessions (sessions.json).</summary>
    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern int oyna_host_clear_history(IntPtr host);

    /// <summary>ABI 19: whether the trusted device with this 32-byte key is on this PC now.</summary>
    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern int oyna_host_device_connected(IntPtr host, byte* publicKey, out byte connected);

    /// ABI 19: one live picture for the card of one of your own devices, as BGRA.
    /// Blocks up to a few seconds; never call it on the UI thread.
    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern int oyna_thumbnail_fetch(
        ConnectRequest* request,
        IntPtr identity,
        byte* outBgra,
        nuint capacity,
        out uint width,
        out uint height);

    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern int oyna_host_set_paused(IntPtr host, int paused);

    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern int oyna_host_is_paused(IntPtr host, out int paused);

    /// <summary>
    /// on_prompt: (user_data, id, kind, peer, digits, shapes, colors);
    /// on_cancel: (user_data, id). Both run on an engine thread.
    /// </summary>
    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern int oyna_host_set_prompt_callbacks(IntPtr onPrompt, IntPtr onCancel, void* userData);

    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern int oyna_host_answer_prompt(uint id, int answer);

    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern int oyna_identity_open(
        [MarshalAs(UnmanagedType.LPUTF8Str)] string dataDir,
        [MarshalAs(UnmanagedType.LPUTF8Str)] string deviceName,
        out IntPtr identity);

    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern void oyna_identity_free(IntPtr identity);

    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern int oyna_identity_trusted_count(IntPtr identity, out uint count);

    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern unsafe int oyna_identity_trusted_get(
        IntPtr identity,
        uint index,
        byte* nameBuf,
        nuint nameCap,
        out byte platform,
        out byte control,
        byte* keyOut);

    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern unsafe int oyna_identity_revoke(IntPtr identity, byte* publicKey);

    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern unsafe int oyna_identity_device_name(
        IntPtr identity,
        byte* nameBuf,
        nuint nameCap);

    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern int oyna_identity_set_device_name(
        IntPtr identity,
        [MarshalAs(UnmanagedType.LPUTF8Str)] string name);

    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern int oyna_identity_has_chosen_name(IntPtr identity, out byte chosen);

    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern unsafe int oyna_identity_trusted_meta(
        IntPtr identity,
        uint index,
        out byte kind,
        out byte askEachTime,
        out byte permissionsBits,
        out ulong lastSeen,
        byte* nicknameBuf,
        nuint nicknameCap);

    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern unsafe int oyna_identity_set_ask_each_time(
        IntPtr identity,
        byte* publicKey,
        byte ask);

    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern unsafe int oyna_identity_set_permissions(
        IntPtr identity,
        byte* publicKey,
        byte permissionsBits);

    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern unsafe int oyna_identity_set_nickname(
        IntPtr identity,
        byte* publicKey,
        [MarshalAs(UnmanagedType.LPUTF8Str)] string? nickname);

    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern unsafe int oyna_identity_promote_to_mine(
        IntPtr identity,
        byte* publicKey);

    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern unsafe int oyna_identity_wake(
        IntPtr identity,
        byte* publicKey,
        out uint sent);

    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern uint oyna_identity_my_devices_soft_cap();

    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern IntPtr oyna_pairing_start(
        IntPtr identity,
        [MarshalAs(UnmanagedType.LPUTF8Str)] string host,
        ushort port,
        IntPtr onRequest,
        IntPtr onResult,
        void* userData,
        out int error);

    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern int oyna_pairing_answer(
        IntPtr pairing, int choice, [MarshalAs(UnmanagedType.LPUTF8Str)] string? code);

    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern int oyna_pairing_was_downgraded(IntPtr pairing);

    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern void oyna_pairing_free(IntPtr pairing);

    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern IntPtr oyna_session_listen(
        ConnectRequest* request, IntPtr identity, SessionCallbacks* callbacks, out int error, byte* key);

    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern IntPtr oyna_session_connect(
        ConnectRequest* request,
        IntPtr identity,
        SessionCallbacks* callbacks,
        out int error);

    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern int oyna_session_disconnect(IntPtr session);

    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern void oyna_session_free(IntPtr session);

    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern int oyna_session_metrics(IntPtr session, out Metrics metrics);

    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern int oyna_session_send_pointer(
        IntPtr session, ushort x, ushort y, byte buttons, byte action, short scrollX, short scrollY);

    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern int oyna_session_send_key(IntPtr session, int down, uint keysym);

    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern int oyna_session_send_clipboard(
        IntPtr session, [MarshalAs(UnmanagedType.LPUTF8Str)] string text);

    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern int oyna_session_request_clipboard(IntPtr session);

    /// <summary>ABI 24: sends the picture on this PC's clipboard, if it is a new one. Returns at once.</summary>
    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern int oyna_session_send_clipboard_picture(IntPtr session);

    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern int oyna_session_send_files(IntPtr session, IntPtr paths, nuint count);

    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern int oyna_session_file_progress(IntPtr session, out FileProgress progress);

    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern IntPtr oyna_session_file_detail(IntPtr session);

    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern int oyna_session_cancel_files(IntPtr session);

    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern int oyna_session_request_keyframe(IntPtr session);

    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern int oyna_session_set_audio(IntPtr session, int enabled, int opus);

    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern int oyna_session_set_bitrate(IntPtr session, uint bitrateKbps);

    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern int oyna_session_select_display(IntPtr session, uint displayId);

    // ABI 15: the displays the host offers, for the session's picker.
    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern uint oyna_session_display_count(IntPtr session);

    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern unsafe int oyna_session_display_at(
        IntPtr session, uint index, out uint id, out ushort width, out ushort height, byte* nameBuf, nuint nameCap);

    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern int oyna_session_send_touch(
        IntPtr session, uint touchId, ushort x, ushort y, byte action, ushort pressure, ushort majorAxis, ushort minorAxis);

    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern int oyna_session_send_pen(
        IntPtr session, ushort x, ushort y, ushort pressure, sbyte tiltX, sbyte tiltY, byte buttons, byte action);

    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern int oyna_session_pad_capability(IntPtr session, out byte maxPads);

    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern int oyna_session_attach_pad(
        IntPtr session, byte pad, byte kind, [MarshalAs(UnmanagedType.LPUTF8Str)] string name);

    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern int oyna_session_update_pad(
        IntPtr session, byte pad, uint buttons, ushort leftTrigger, ushort rightTrigger,
        short leftStickX, short leftStickY, short rightStickX, short rightStickY);

    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern int oyna_session_update_pad_raw(
        IntPtr session, byte pad, byte kind, uint buttons, float leftTrigger, float rightTrigger,
        float leftStickX, float leftStickY, float rightStickX, float rightStickY);

    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern int oyna_session_detach_pad(IntPtr session, byte pad);

    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern int oyna_session_send_relative(
        IntPtr session, short dx, short dy, byte buttons);

    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern int oyna_session_set_pointer_sensitivity(IntPtr session, float sensitivity);

    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern int oyna_session_pointer_sensitivity(IntPtr session, out float sensitivity);

    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern int oyna_session_game_capability(IntPtr session);

    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern int oyna_session_mode(IntPtr session, out int mode, out int pinned);

    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern int oyna_session_set_mode(IntPtr session, int mode);

    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern int oyna_session_clear_mode_pin(IntPtr session);

    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern int oyna_session_cursor_captured(IntPtr session);

    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern int oyna_auto_relative(int captured, int mode, int manual);

    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern int oyna_session_set_paused(IntPtr session, int paused);

    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern int oyna_session_is_paused(IntPtr session, out int paused);

    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern int oyna_session_is_preconnected(IntPtr session, out int preconnected);

    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern int oyna_session_activate(IntPtr session);

    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern int oyna_session_trigger_tcp_fallback(IntPtr session);

    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern int oyna_session_pre_connect(
        in ConnectRequest request,
        IntPtr identity);

    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern int oyna_session_cancel_pre_connect();

    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern int oyna_presenter_supported();

    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern IntPtr oyna_presenter_create(
        IntPtr parentHwnd, int x, int y, int width, int height, int codec,
        int streamWidth, int streamHeight, int fps);

    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern IntPtr oyna_presenter_create_composition(
        IntPtr captureWindow, int width, int height, int codec,
        int streamWidth, int streamHeight, int fps);

    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern int oyna_presenter_picture(IntPtr presenter, [Out] byte[]? buffer, int capacity);

    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern IntPtr oyna_presenter_swap_chain(IntPtr presenter);

    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern int oyna_presenter_resize(
        IntPtr presenter, int width, int height);

    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern void oyna_presenter_reproject(
        IntPtr presenter, int dx, int dy);

    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern uint oyna_presenter_keysym(int vk, int scanCode);

    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern void oyna_presenter_destroy(IntPtr presenter);

    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern int oyna_presenter_set_frame(
        IntPtr presenter, int x, int y, int width, int height);

    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern int oyna_presenter_set_visible(IntPtr presenter, int visible);

    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern int oyna_presenter_configure(
        IntPtr presenter, int codec, int streamWidth, int streamHeight, int fps);

    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern int oyna_presenter_reset(IntPtr presenter);

    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern int oyna_presenter_push(
        IntPtr presenter, byte* data, nuint len, ulong ptsUs, int keyframe);

    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern int oyna_presenter_set_relative(IntPtr presenter, int enabled);

    /// <summary>
    /// Asks for tearing presents, which is what lets a VRR panel follow our
    /// frames instead of the other way round (Phase 3 plan 08 M3). The swap
    /// chain is rebuilt on the render thread, so this is safe from the UI
    /// thread at any time.
    /// </summary>
    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern int oyna_presenter_set_tearing(IntPtr presenter, int enabled);

    /// <summary>Whether the live swap chain actually carries the tearing flag.</summary>
    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern int oyna_presenter_tearing_active(IntPtr presenter);

    /// <summary>
    /// Whether tearing is allowed, and why not when it is not: 0 allowed,
    /// 1 the person turned it off, 2 the window is not full screen, 3 the
    /// session is in desk mode. The rule is Rust so both shells agree.
    /// </summary>
    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern int oyna_presenter_tearing_decision(int game, int fullscreen, int personEnabled);

    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern void oyna_presenter_bind_session(IntPtr presenter, IntPtr session);

    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern void oyna_presenter_set_log_callback(IntPtr callback);

    [DllImport(Dll, CallingConvention = CallingConvention.Cdecl)]
    internal static extern int oyna_presenter_stats(IntPtr presenter, out PresenterStats stats);

    internal static string LastError()
    {
        var pointer = oyna_last_error_message();
        return pointer == IntPtr.Zero ? string.Empty : Marshal.PtrToStringUTF8(pointer) ?? string.Empty;
    }
}

[StructLayout(LayoutKind.Sequential)]
internal unsafe struct HostRecord
{
    public IntPtr Name;
    public IntPtr Host;
    public IntPtr Role;
    public IntPtr Security;
    public ushort Port;
    public fixed byte Reserved[6];
}

[StructLayout(LayoutKind.Sequential)]
internal struct ConnectRequest
{
    public IntPtr Host;
    public IntPtr PairingCode;
    public ushort Port;
    public ushort Width;
    public ushort Height;
    public ushort Fps;
    public uint BitrateKbps;
    public int Auth;
    public byte Quality;
    public byte Transport;
    public byte Codec;
    public byte CodecMask;
}

[StructLayout(LayoutKind.Sequential)]
internal unsafe struct StreamInfo
{
    public uint DisplayId;
    public ushort Width;
    public ushort Height;
    public ushort Fps;
    public ushort UdpSourcePort;
    public float PointWidth;
    public float PointHeight;
    public byte Codec;
    public byte Encrypted;
    public byte Transport;
    public byte InputSpace;
    public byte UplinkNack;
    public fixed byte Reserved[3];
}

[StructLayout(LayoutKind.Sequential)]
internal unsafe struct AccessUnit
{
    public ulong PtsUs;
    public byte* Data;
    public nuint Len;
    public byte Keyframe;
    public fixed byte Reserved[7];
}

[StructLayout(LayoutKind.Sequential)]
internal unsafe struct AudioPacket
{
    public ulong PtsUs;
    public byte* Data;
    public nuint Len;
    public uint SampleRate;
    public uint LostBefore;
    public ushort SamplesPerFrame;
    public byte Channels;
    public byte Encoding;
}

[StructLayout(LayoutKind.Sequential)]
internal struct Metrics
{
    public double RttMs;
    public double EncodeMs;
    public double TransitMs;
    public double CaptureAgeMs;
    public double RttP95Ms;
    public double EncodeP95Ms;
    public double TransitP95Ms;
    public double CaptureAgeP95Ms;
    public double PacketLossPct;
    public double PacketLossP95Pct;
    public ulong Pongs;
}

[StructLayout(LayoutKind.Sequential)]
internal struct HostConfig
{
    public ushort Port;
    public ushort Fps;
    public uint BitrateKbps;
    public byte ViewOnly;
    public byte AllowPairing;
    public byte Reserved0;
    public byte Reserved1;
    public IntPtr DeviceDir;
    public IntPtr InstanceName;
    /// <summary>
    /// ABI 11: match the viewer's screen. 0 off, 1 match whatever the viewer's
    /// screen turns out to be, 2 never touched. The mode itself comes from the
    /// viewer, which is the only side that knows its own screen.
    /// </summary>
    public byte MatchScreen;
    /// <summary>ABI 11: the person has been told the screen goes dark.</summary>
    public byte MatchConfirmed;
    public byte Reserved2a;
    public byte Reserved2b;
}

[StructLayout(LayoutKind.Sequential)]
internal struct HostStatus
{
    public int State;
    public ushort Port;
    public byte PairingOpen;
    public byte Paused;
    public uint Viewers;
    public uint Trusted;
    public uint FilesReceived;
    public uint FilesPending;
    public uint Controlling;
    /// <summary>0 missing, 1 ready, 2 failed (ABI 10).</summary>
    public int ControllerDriver;
    /// <summary>Pads a viewer attached and this host refused (ABI 10).</summary>
    public uint PadsRefused;
    public uint Activated;
}

[StructLayout(LayoutKind.Sequential)]
internal struct FileProgress
{
    public uint TransferId;
    public int State;
    public int Outcome;
    public uint Files;
    public ulong TotalBytes;
    public ulong SentBytes;
    public ulong WrittenBytes;
}

[StructLayout(LayoutKind.Sequential)]
internal unsafe struct SessionCallbacks
{
    public delegate* unmanaged[Cdecl]<void*, int, byte*, void> OnState;
    public delegate* unmanaged[Cdecl]<void*, StreamInfo*, void> OnInfo;
    public delegate* unmanaged[Cdecl]<void*, AccessUnit*, void> OnVideo;
    public delegate* unmanaged[Cdecl]<void*, AudioPacket*, void> OnAudio;
    public delegate* unmanaged[Cdecl]<void*, byte*, void> OnClipboard;
    public delegate* unmanaged[Cdecl]<void*, byte*, void> OnNotice;
    public delegate* unmanaged[Cdecl]<void*, byte, ushort, ushort, void> OnRumble;
    public delegate* unmanaged[Cdecl]<void*, int, int, void> OnMode;
    /// <summary>ABI 12: the host's game took or released the mouse.</summary>
    public delegate* unmanaged[Cdecl]<void*, int, void> OnCursorCaptured;
    /// <summary>ABI 24: the host's picture is on this PC's clipboard now.</summary>
    public delegate* unmanaged[Cdecl]<void*, void> OnClipboardPicture;
    public void* UserData;
}

[StructLayout(LayoutKind.Sequential)]
internal unsafe struct PresenterStats
{
    public ulong Frames;
    public ulong Decoded;
    public ulong Presented;
    public ulong Failures;
    public int Status;
    public byte NeedsKeyframe;
    public fixed byte Reserved[3];
    public long FirstDecodedQpc;
    public long FirstPresentQpc;
}

internal static class NativeStrings
{
    internal static IntPtr Utf8(string? value)
    {
        if (string.IsNullOrEmpty(value))
        {
            return IntPtr.Zero;
        }
        var bytes = System.Text.Encoding.UTF8.GetBytes(value + "\0");
        var pointer = Marshal.AllocHGlobal(bytes.Length);
        Marshal.Copy(bytes, 0, pointer, bytes.Length);
        return pointer;
    }

    internal static string FromUtf8(IntPtr pointer)
    {
        return pointer == IntPtr.Zero ? string.Empty : Marshal.PtrToStringUTF8(pointer) ?? string.Empty;
    }
}
