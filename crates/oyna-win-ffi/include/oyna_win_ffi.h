/*
 * The C ABI behind windows-app/Oyna.WinUI.
 *
 * The WinUI shell is C# and never speaks OYN1. Discovery, this device's
 * identity, viewer sessions and the native presenter all live in
 * `oyna_win_ffi.dll`; this header is the hand-maintained contract between the
 * two, and `crates/oyna-win-ffi/tests/header_layout.rs` pins every size and
 * field offset so a reorder cannot silently change it.
 *
 * Version 2 added input, clipboard/notice callbacks and the native presenter.
 * Version 10 added the controller driver state, version 11 the host's
 * match-screen fields and the virtual display probe, version 12 the
 * cursor-captured callback with the shared auto-relative rule, version 13
 * trusted-device listing/revocation and OynaHostRecord.reserved[0] paired flag,
 * and version 14 device tiers (Once/Saved/My Devices), device names, and
 * tier/device management (removing oyna_host_cast_to).
 * The app refuses to load a DLL whose oyna_win_ffi_abi_version() differs.
 *
 * Threading: discovery and session callbacks run on Rust threads; a UI must
 * marshal them to its own dispatcher. Every function may be called from any
 * thread except oyna_discovery_stop (joins the scan thread) and
 * oyna_session_free, which may be called at any time from a thread that is
 * not inside a session callback: it starts no callback after it, not even
 * CLOSED, and returns once the running ones have returned.
 */
#ifndef OYNA_WIN_FFI_H
#define OYNA_WIN_FFI_H

#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

#define OYNA_WIN_FFI_ABI_VERSION 27u

/* Controller driver state (ABI 10, OynaHostStatus.controller_driver). */
#define OYNA_DRIVER_MISSING 0 /* not installed: offer the installer */
#define OYNA_DRIVER_READY 1   /* installed and usable */
#define OYNA_DRIVER_FAILED 2  /* the probe failed: say why, do not offer */

/* Error codes. */
#define OYNA_OK 0
#define OYNA_ERROR_INVALID_ARGUMENT 1
#define OYNA_ERROR_NOT_AVAILABLE 2
#define OYNA_ERROR_NOT_CONNECTED 3
#define OYNA_ERROR_INTERNAL 4

/* Session states. */
#define OYNA_STATE_CONNECTING 1
#define OYNA_STATE_STREAMING 2
#define OYNA_STATE_CLOSED 3
#define OYNA_STATE_FAILED 4
#define OYNA_STATE_RESUMING 5

/* Authentication modes (OynaConnectRequest.auth). */
#define OYNA_AUTH_PLAIN 0
#define OYNA_AUTH_DEVICE 1
#define OYNA_AUTH_ONE_OFF 2
#define OYNA_AUTH_PINNED 3

/* Media transports (OynaConnectRequest.transport). */
#define OYNA_TRANSPORT_TCP 0
#define OYNA_TRANSPORT_UDP 1

/* Codecs. */
#define OYNA_CODEC_H264 1
#define OYNA_CODEC_HEVC 2
#define OYNA_CODEC_AV1 3
#define OYNA_CODEC_MASK_ALL 7

/* Pointer actions (oyna_session_send_pointer). */
#define OYNA_MOUSE_MOVE 0
#define OYNA_MOUSE_DOWN 1
#define OYNA_MOUSE_UP 2
#define OYNA_MOUSE_SCROLL 3
#define OYNA_MOUSE_RELATIVE 4

/* Pairing results and answers. */
#define OYNA_PAIRING_PAIRED 0      /* saved one-to-one */
#define OYNA_PAIRING_FAILED 1
#define OYNA_PAIRING_DECLINED 2
#define OYNA_PAIRING_PAIRED_ONCE 3 /* trusted for this visit only; not stored */
#define OYNA_PAIRING_PAIRED_MINE 4 /* added to My Devices */
#define OYNA_PAIR_ACCEPT 0         /* save one-to-one */
#define OYNA_PAIR_REJECT 1
#define OYNA_PAIR_ENTER_CODE 2
#define OYNA_PAIR_ACCEPT_ONCE 3 /* codes match; this visit only */
#define OYNA_PAIR_ACCEPT_MINE 4 /* codes match; add to My Devices */

uint32_t oyna_win_ffi_abi_version(void);

/* Device actions on the active Drop service. Commands and events are UTF-8 JSON local to WinUI.
 * Release each non-null result from next exactly once. */
uint8_t oyna_output_preset(uint8_t code);
/* Mode 255 reads an item into the supplied buffer, returning byte count or -1.
 * Local modes take the buffer as input. Run reads off the UI thread. */
int32_t oyna_drop_shared(const char *peer, uint8_t mode, const char *item, uint8_t *buffer, int32_t length);
uint8_t oyna_drop_claim(uint64_t id);
void oyna_session_mark(void *session, uint8_t kind, uint32_t point);
void oyna_enable_marks(uint8_t on);
uint64_t oyna_take_mark(void);
int32_t oyna_drop_command(const char *json);
char *oyna_drop_next(void);
void oyna_drop_release(char *json);

/* The last failure on this thread. Owned by the DLL, valid until the next
 * failing call on the same thread; never null, empty means "no message". */
const char *oyna_last_error_message(void);

/* Install file logging under log_dir. Idempotent. */
int32_t oyna_win_ffi_init(const char *log_dir);

/* ---- Discovery ---------------------------------------------------------- */

typedef struct OynaHostRecord {
    const char *name;     /* advertised name or service instance name */
    const char *host;     /* IPv4 or IPv6 address, as text */
    const char *role;     /* host, loginwindow, unknown */
    const char *security; /* pinned-tls13, legacy, unknown */
    uint16_t port;        /* control port, 5901 */
    uint8_t reserved[6];  /* reserved[0]: 1 if paired/trusted (ABI 13), else 0 */
} OynaHostRecord;

typedef void (*OynaHostCallback)(void *user_data, const OynaHostRecord *host);

/* One scan round on a background thread. Stop it with oyna_discovery_stop. */
void *oyna_discovery_start(OynaHostCallback callback, void *user_data, int32_t *out_error);
void oyna_discovery_stop(void *discovery);

/* ---- This device -------------------------------------------------------- */

/* Open or create the identity under data_dir, sealed by DPAPI. */
int32_t oyna_identity_open(const char *data_dir, const char *device_name, void **out_identity);
void oyna_identity_free(void *identity);
int32_t oyna_identity_trusted_count(const void *identity, uint32_t *out_count);
int32_t oyna_identity_trusted_get(const void *identity, uint32_t index, char *name_buf,
                                  uintptr_t name_cap, uint8_t *out_platform,
                                  uint8_t *out_control, uint8_t *key_out);
int32_t oyna_identity_revoke(const void *identity, const uint8_t *public_key);
int32_t oyna_identity_device_name(const void *identity, char *name_buf, uintptr_t name_cap);
int32_t oyna_identity_set_device_name(const void *identity, const char *name);
int32_t oyna_identity_has_chosen_name(const void *identity, uint8_t *out_chosen);
int32_t oyna_identity_trusted_meta(const void *identity, uint32_t index, uint8_t *out_kind,
                                   uint8_t *out_ask_each_time, uint8_t *out_permissions_bits,
                                   uint64_t *out_last_seen, char *nickname_buf,
                                   uintptr_t nickname_cap);
int32_t oyna_identity_set_ask_each_time(const void *identity, const uint8_t *public_key,
                                        uint8_t ask);
int32_t oyna_identity_set_permissions(const void *identity, const uint8_t *public_key,
                                      uint8_t permissions_bits);
int32_t oyna_identity_set_nickname(const void *identity, const uint8_t *public_key,
                                   const char *nickname);
int32_t oyna_identity_promote_to_mine(const void *identity, const uint8_t *public_key);
/* Sends a sleeping trusted device its magic packet; blocks about 200 ms.
 * OYNA_ERROR_NOT_AVAILABLE when the device has not said how to wake it. */
int32_t oyna_identity_wake(const void *identity, const uint8_t *public_key, uint32_t *out_sent);
uint32_t oyna_identity_my_devices_soft_cap(void);

/* ---- Pairing ------------------------------------------------------------ */

/* The comparison is ready. `digits` and `peer_name` are borrowed for the call;
 * `shapes` and `colors` point to four bytes each (shape/colour index 0..8). */
typedef void (*OynaPairingRequestCallback)(void *user_data, const char *peer_name,
                                           const char *digits, const uint8_t *shapes,
                                           const uint8_t *colors);

/* Called once: status is OYNA_PAIRING_*; detail is borrowed and null for
 * OYNA_PAIRING_PAIRED. */
typedef void (*OynaPairingResultCallback)(void *user_data, int32_t status,
                                          const char *detail);

void *oyna_pairing_start(const void *identity, const char *host, uint16_t port,
                         OynaPairingRequestCallback on_request,
                         OynaPairingResultCallback on_result,
                         void *user_data, int32_t *out_error);
int32_t oyna_pairing_answer(void *pairing, int32_t choice, const char *code);
int32_t oyna_pairing_was_downgraded(const void *pairing);
void oyna_pairing_free(void *pairing);

/* ---- Sessions ----------------------------------------------------------- */

typedef struct OynaConnectRequest {
    const char *host;         /* name or IPv4 address, no colon */
    const char *pairing_code; /* long code, only for OYNA_AUTH_PINNED */
    uint16_t port;            /* 5901 */
    uint16_t width;           /* 1..7680 */
    uint16_t height;          /* 1..7680 */
    uint16_t fps;             /* 1..240 */
    uint32_t bitrate_kbps;    /* 1..1000000 */
    int32_t auth;             /* OYNA_AUTH_* */
    uint8_t quality;          /* 0 default, else 50..95 */
    uint8_t transport;        /* OYNA_TRANSPORT_* */
    uint8_t codec;            /* wire id when codec_mask is zero */
    uint8_t codec_mask;       /* 0 for a single-codec hello */
} OynaConnectRequest;

typedef struct OynaStreamInfo {
    uint32_t display_id;
    uint16_t width;
    uint16_t height;
    uint16_t fps;
    uint16_t udp_source_port;
    float point_width;
    float point_height;
    uint8_t codec;       /* OYNA_CODEC_* */
    uint8_t encrypted;
    uint8_t transport;   /* OYNA_TRANSPORT_* */
    uint8_t input_space; /* 0 video pixels, 1 desktop points */
    uint8_t uplink_nack;
    uint8_t reserved[3];
} OynaStreamInfo;

typedef struct OynaAccessUnit {
    uint64_t pts_us;
    const uint8_t *data; /* Annex-B or OBU; valid only during the callback */
    uintptr_t len;
    uint8_t keyframe;
    uint8_t reserved[7];
} OynaAccessUnit;

typedef struct OynaAudioPacket {
    uint64_t pts_us;
    const uint8_t *data; /* interleaved i16 PCM, or one Opus packet */
    uintptr_t len;
    uint32_t sample_rate;
    uint32_t lost_before;
    uint16_t samples_per_frame;
    uint8_t channels;
    uint8_t encoding; /* 1 PCM, 2 Opus */
} OynaAudioPacket;

typedef struct OynaMetrics {
    double rtt_ms;
    double encode_ms;
    double transit_ms;
    double capture_age_ms;
    double rtt_p95_ms;
    double encode_p95_ms;
    double transit_p95_ms;
    double capture_age_p95_ms;
    double packet_loss_pct;
    double packet_loss_p95_pct;
    uint64_t pongs;
} OynaMetrics;

typedef struct OynaMediaPathStats {
    uint64_t cpu_pixel_bytes;
    uint64_t gpu_copies;
    uint64_t blocking_waits;
    uint64_t bitstream_bytes;
    uint64_t allocations;
    uint32_t frames_waiting_for_present;
    uint32_t reserved;
    uint64_t dropped_frames;
    uint64_t audio_underruns;
    double decode_ms;
    double present_latency_ms;
    double present_jitter_ms;
    uint64_t presentation_gaps;
} OynaMediaPathStats;

typedef struct OynaFileProgress {
    uint32_t transfer_id;
    /* 0 offering, 1 sending, 2 finished, 3 no transfer. */
    int32_t state;
    /* 0 none, 1 complete, 2 cancelled, 3 cancelled by the host, 4 disconnected,
     * 5 failed. */
    int32_t outcome;
    uint32_t files;
    uint64_t total_bytes;
    uint64_t sent_bytes;
    uint64_t written_bytes;
} OynaFileProgress;

typedef void (*OynaStateCallback)(void *user_data, int32_t state, const char *detail);
typedef void (*OynaInfoCallback)(void *user_data, const OynaStreamInfo *info);
typedef void (*OynaVideoCallback)(void *user_data, const OynaAccessUnit *unit);
typedef void (*OynaAudioCallback)(void *user_data, const OynaAudioPacket *packet);
typedef void (*OynaClipboardCallback)(void *user_data, const char *text);
typedef void (*OynaNoticeCallback)(void *user_data, const char *text);
/* The host asked a pad's motors to run (Phase 3 plan 03). `low` is the large
 * motor and `high` the small one, both 0..=65535; (0, 0) is a stop, sent when
 * the host says so or when its ttl passed without a refresh. */
typedef void (*OynaRumbleCallback)(void *user_data, uint8_t pad, uint16_t low,
                                   uint16_t high);
/* The session mode changed and the host confirmed it (Phase 3 plan 02).
 * `source` is one of the OYNA_MODE_SOURCE_* values. */
typedef void (*OynaModeCallback)(void *user_data, int32_t mode, int32_t source);
/* The host's game took the mouse, or gave it back (Phase 3 plan 07 M6).
 * `captured` is 1 when the host's cursor is hidden *and* confined to less than
 * its display, which is what a first-person game does when it takes the mouse
 * for aiming. Ask oyna_auto_relative what to do; a manual toggle still wins.
 * Called from a viewer thread, and only when the state changes. */
typedef void (*OynaCursorCapturedCallback)(void *user_data, int32_t captured);

/* A picture from the host is on this PC's clipboard now, ready to paste. */
typedef void (*OynaClipboardPictureCallback)(void *user_data);

typedef struct OynaSessionCallbacks {
    OynaStateCallback on_state; /* required */
    OynaInfoCallback on_info;
    OynaVideoCallback on_video;
    OynaAudioCallback on_audio;
    OynaClipboardCallback on_clipboard;
    OynaNoticeCallback on_notice;
    OynaRumbleCallback on_rumble;                  /* optional */
    OynaModeCallback on_mode;                      /* optional */
    OynaCursorCapturedCallback on_cursor_captured; /* optional, ABI 12 */
    OynaClipboardPictureCallback on_clipboard_picture; /* optional, ABI 24 */
    void *user_data;
} OynaSessionCallbacks;

/* Open a session and return immediately. */
void *oyna_session_connect(const OynaConnectRequest *request,
                           const void *identity,
                           const OynaSessionCallbacks *callbacks,
                           int32_t *out_error);

/* ABI 24. The 32-byte peer key is copied before returning. */
void *oyna_session_listen(const OynaConnectRequest *request, const void *identity,
                          const OynaSessionCallbacks *callbacks, int32_t *out_error,
                          const uint8_t *key);
int32_t oyna_session_disconnect(void *session);
void oyna_session_free(void *session);

/* ABI 19: one still picture of a paired device for its card, as BGRA
 * (top-down, opaque). Blocks up to a few seconds; call off the UI thread.
 * request must use OYNA_AUTH_DEVICE; codec, size and transport are replaced
 * (H.264 at 480x270 over TCP). Writes the size to out_width/out_height and
 * width*height*4 bytes to out_bgra. Returns OYNA_ERROR_INVALID_ARGUMENT
 * (size written) when capacity is too small, OYNA_ERROR_NOT_CONNECTED when
 * no picture came, OYNA_ERROR_NOT_AVAILABLE off Windows. Sides are at most
 * OYNA_THUMBNAIL_MAX_SIDE. */
#define OYNA_THUMBNAIL_MAX_SIDE 1920u
int32_t oyna_thumbnail_fetch(const OynaConnectRequest *request,
                             const void *identity, uint8_t *out_bgra,
                             uintptr_t capacity, uint32_t *out_width,
                             uint32_t *out_height);
int32_t oyna_session_state(const void *session);
int32_t oyna_session_metrics(const void *session, OynaMetrics *out_metrics);
int32_t oyna_session_media_path_stats(const void *session, OynaMediaPathStats *out_stats);

/* Input. x/y are stream pixels for absolute events; the DLL scales them to
 * the host's pointer space. OYNA_MOUSE_RELATIVE carries signed u16 deltas. */
int32_t oyna_session_send_pointer(void *session, uint16_t x, uint16_t y,
                                  uint8_t buttons, uint8_t action,
                                  int16_t scroll_x, int16_t scroll_y);
int32_t oyna_session_send_key(void *session, int32_t down, uint32_t keysym);

int32_t oyna_session_send_clipboard(void *session, const char *text);
/* ABI 24: send the picture on this PC's clipboard, if it holds a new one.
 * Returns at once and works on a thread of its own.
 * OYNA_ERROR_NOT_AVAILABLE: the host takes only text. */
int32_t oyna_session_send_clipboard_picture(void *session);
/* Text arrives through on_clipboard. Since ABI 24 a picture is put on this
 * PC's clipboard and then on_clipboard_picture runs. */
int32_t oyna_session_request_clipboard(void *session);

/* File drop (plan 06). One transfer per session. `paths` is an array of
 * `count` NUL-terminated UTF-8 absolute paths. */
int32_t oyna_session_send_files(void *session, const char *const *paths,
                                size_t count);
/* 1 while running, 2 once finished, 0 when this session never sent files. */
int32_t oyna_session_file_progress(const void *session,
                                   OynaFileProgress *out_progress);
/* The finished transfer's line ("Sent 2 files", an error, ...), or NULL. */
const char *oyna_session_file_detail(const void *session);
int32_t oyna_session_cancel_files(void *session);
/* Ask the host for an IDR after a decoder reset. The presenter flags the need;
 * the shell consumes it and calls this so recovery does not wait for the
 * host's periodic keyframe. */
int32_t oyna_session_request_keyframe(void *session);
int32_t oyna_session_set_audio(void *session, int32_t enabled, int32_t opus);
int32_t oyna_session_set_bitrate(void *session, uint32_t bitrate_kbps);
int32_t oyna_session_select_display(void *session, uint32_t display_id);
/* ABI 15: the displays the host offers, for a picker. */
uint32_t oyna_session_display_count(const void *session);
int32_t oyna_session_display_at(const void *session, uint32_t index,
                                uint32_t *out_id, uint16_t *out_width,
                                uint16_t *out_height, char *name_buf,
                                size_t name_cap);

/* Multi-touch and stylus contact injection (Phase 2 D5). */
int32_t oyna_session_send_touch(void *session, uint32_t touch_id, uint16_t x,
                                uint16_t y, uint8_t action, uint16_t pressure,
                                uint16_t major_axis, uint16_t minor_axis);
int32_t oyna_session_send_pen(void *session, uint16_t x, uint16_t y,
                              uint16_t pressure, int8_t tilt_x, int8_t tilt_y,
                              uint8_t buttons, uint8_t action);

/* Game input (Phase 3 plans 02, 03 and 07). */

/* Pad kinds, matching the wire. */
#define OYNA_PAD_KIND_XBOX 0
#define OYNA_PAD_KIND_PLAYSTATION 1
#define OYNA_PAD_KIND_SWITCH 2
#define OYNA_PAD_KIND_GENERIC 3
#define OYNA_PAD_KIND_TOUCH 4

/* Session modes. */
#define OYNA_MODE_DESK 0
#define OYNA_MODE_GAME 1

/* Why the mode is what it is. */
#define OYNA_MODE_SOURCE_MANUAL 0
#define OYNA_MODE_SOURCE_CONTROLLER 1
#define OYNA_MODE_SOURCE_FULLSCREEN 2
#define OYNA_MODE_SOURCE_AUTO 3

/* How many pads the host accepts, or 0 when it injects none. */
int32_t oyna_session_pad_capability(const void *session, uint8_t *out_max_pads);
/* `name` is NUL-terminated UTF-8, truncated to the wire limit. */
int32_t oyna_session_attach_pad(void *session, uint8_t pad, uint8_t kind,
                                const char *name);
/* Sticks are -32768..=32767 with up positive, triggers 0..=65535. */
int32_t oyna_session_update_pad(void *session, uint8_t pad, uint32_t buttons,
                                uint16_t left_trigger, uint16_t right_trigger,
                                int16_t left_stick_x, int16_t left_stick_y,
                                int16_t right_stick_x, int16_t right_stick_y);
/* One raw report: sticks -1..=1 with Y up, triggers 0..=1, buttons in the
 * protocol's bit layout. The DLL applies the shared mapping, so every platform
 * feels the same. */
int32_t oyna_session_update_pad_raw(void *session, uint8_t pad, uint8_t kind,
                                    uint32_t buttons, float left_trigger,
                                    float right_trigger, float left_stick_x,
                                    float left_stick_y, float right_stick_x,
                                    float right_stick_y);
int32_t oyna_session_detach_pad(void *session, uint8_t pad);
/* Pointer-locked motion. The DLL owns the running total, so send deltas. */
int32_t oyna_session_send_relative(void *session, int16_t dx, int16_t dy,
                                   uint8_t buttons);
/* Clamped to 0.1..=10.0; the sub-pixel remainder is carried. */
int32_t oyna_session_set_pointer_sensitivity(void *session, float sensitivity);
int32_t oyna_session_pointer_sensitivity(const void *session,
                                         float *out_sensitivity);
/* 1 when the host offers Desk/Game mode, 0 when it does not. */
int32_t oyna_session_game_capability(const void *session);
int32_t oyna_session_mode(const void *session, int32_t *out_mode,
                          int32_t *out_pinned);
int32_t oyna_session_set_mode(void *session, int32_t mode);
int32_t oyna_session_clear_mode_pin(void *session);

/* Whether the host's game currently has the mouse (ABI 12, plan 07 M6): 1 when
 * the host's cursor is hidden and confined, 0 when it is not, -1 before the
 * session finished connecting. Read it once after OYNA_STATE_STREAMING; the
 * callback only fires when the state changes. */
int32_t oyna_session_cursor_captured(const void *session);

/* The shared auto-relative rule (ABI 12, plan 07 M6). `captured` is non-zero
 * while the host's game has the cursor; `mode` is OYNA_MODE_*; `manual` is 1
 * for "the person turned relative mouse on", 0 for off, and -1 when they have
 * not touched it. Returns 1 when the pointer should lock. A manual choice always
 * wins, and desk mode never locks on its own; an unknown mode counts as desk. */
int32_t oyna_auto_relative(int32_t captured, int32_t mode, int32_t manual);

/* Pause control (Phase 2 D5). */
int32_t oyna_session_set_paused(void *session, int32_t paused);
int32_t oyna_session_is_paused(const void *session, int32_t *out_paused);

/* Pre-connect & Fast connect (Phase 2 D8). */
int32_t oyna_session_is_preconnected(const void *session, int32_t *out_preconnected);
int32_t oyna_session_activate(void *session);
int32_t oyna_session_trigger_tcp_fallback(void *session);
/* ABI 25 returns 1 when queued. The caller can release its strings immediately.
 * Cancel stops pending handshakes and discards ready standby sessions. */
int32_t oyna_session_pre_connect(const OynaConnectRequest *request, const void *identity);
int32_t oyna_session_cancel_pre_connect(void);



/* ---- Native presenter --------------------------------------------------- */

int32_t oyna_presenter_supported(void);

/* Create the overlay inside a top-level window, in client pixels. */
void *oyna_presenter_create(void *parent_hwnd, int32_t x, int32_t y,
                            int32_t width, int32_t height, int32_t codec,
                            int32_t stream_width, int32_t stream_height, int32_t fps);

/* Create a composition surface for a WinUI SwapChainPanel. `capture_window`
 * is kept out of screen capture in a release build (null is allowed). Read the
 * swap chain with oyna_presenter_swap_chain and hand it to
 * ISwapChainPanelNative::SetSwapChain; input comes from the shell. */
void *oyna_presenter_create_composition(void *capture_window,
                                        int32_t width, int32_t height, int32_t codec,
                                        int32_t stream_width, int32_t stream_height,
                                        int32_t fps);
/* Borrowed IDXGISwapChain1*; the presenter owns it. */
void *oyna_presenter_swap_chain(void *presenter);
/* null/0 requests, null/1 cancels, otherwise poll for PGM bytes. */
int32_t oyna_presenter_picture(void *presenter, uint8_t *out, int32_t capacity);
/* Composition surface size, in physical pixels. */
int32_t oyna_presenter_resize(void *presenter, int32_t width, int32_t height);
/* Plan 12 R1 prototype: shift the last picture for a wheel delta. No effect
 * unless the viewer runs with OYNA_REPROJECT=1. */
void oyna_presenter_reproject(void *presenter, int32_t dx, int32_t dy);
/* Win32 virtual key + scan code -> X11 keysym; 0 when unmapped. */
uint32_t oyna_presenter_keysym(int32_t vk, int32_t scan_code);
void oyna_presenter_destroy(void *presenter);
int32_t oyna_presenter_set_frame(void *presenter, int32_t x, int32_t y,
                                 int32_t width, int32_t height);
int32_t oyna_presenter_set_visible(void *presenter, int32_t visible);
int32_t oyna_presenter_configure(void *presenter, int32_t codec,
                                 int32_t stream_width, int32_t stream_height, int32_t fps);
int32_t oyna_presenter_reset(void *presenter);
/* The access unit bytes are copied before this returns. */
int32_t oyna_presenter_push(void *presenter, const uint8_t *data, uintptr_t len,
                            uint64_t pts_us, int32_t keyframe);
int32_t oyna_presenter_set_relative(void *presenter, int32_t enabled);

/**
 * Asks for tearing presents, which is what lets a VRR panel follow our frames
 * instead of the other way round (plan 08 M3). The swap chain is rebuilt on the
 * render thread, so this is safe to call from the UI thread at any time.
 *
 * Whether the machine can actually tear is oyna_presenter_tearing_active, not
 * this: an adapter or an OS that refuses the flag leaves it at 0.
 */
int32_t oyna_presenter_set_tearing(void *presenter, int32_t enabled);

/**
 * Whether tearing is allowed, and why not when it is not (plan 08 M3).
 *
 * Returns 0 when the presenter should tear, or a refusal code the shell can
 * turn into a sentence: 1 the person turned it off, 2 the window is not full
 * screen, 3 the session is in desk mode. The rule is Rust so the Tauri and
 * WinUI shells cannot disagree about it.
 */
int32_t oyna_presenter_tearing_decision(int32_t game, int32_t fullscreen,
                                        int32_t person_enabled);

/** Whether the live swap chain actually carries the tearing flag. */
int32_t oyna_presenter_tearing_active(const void *presenter);
/* Route this presenter's pointer/key events to session; null unbinds. */
void oyna_presenter_bind_session(void *presenter, void *session);
void oyna_presenter_set_log_callback(void (*callback)(const char *message));

typedef struct OynaPresenterStats {
    uint64_t frames;
    uint64_t decoded;
    uint64_t presented;
    uint64_t failures;
    int32_t status;
    uint8_t needs_keyframe;
    uint8_t reserved[3];
    /* ABI 26. Local QueryPerformanceCounter ticks, zero until each event. */
    int64_t first_decoded_qpc;
    int64_t first_present_qpc;
} OynaPresenterStats;

int32_t oyna_presenter_stats(const void *presenter, OynaPresenterStats *out_stats);

/* --- Sharing this PC (ABI 4) ---------------------------------------------
 *
 * The same DLL that views another computer can share this one. The engine
 * runs on its own Rust thread; consent and pairing prompts are native message
 * boxes unless the shell registers prompt callbacks (ABI 6, below). Poll
 * oyna_host_status for the numbers
 * the UI shows. oyna_host_stop joins the engine thread: call it off the UI
 * thread.
 */

#define OYNA_HOST_STOPPED 0
#define OYNA_HOST_RUNNING 1
#define OYNA_HOST_FAILED 2
#define OYNA_HOST_STOPPING 3

typedef struct OynaHostConfig {
    uint16_t port;            /* 0 = 5901 */
    uint16_t fps;             /* 0 = 60 */
    uint32_t bitrate_kbps;    /* 0 = 50000 */
    uint8_t view_only;
    uint8_t allow_pairing;    /* open the two-minute offer at start */
    uint8_t reserved[2];
    const char *device_dir;   /* null = %LOCALAPPDATA%\Oyna\device */
    const char *instance_name;/* null = COMPUTERNAME */
    /* ABI 11: match the viewer's screen. 0 = off, 1 = match whatever the
     * viewer's screen turns out to be, 2 = never touched (the default). The
     * mode itself comes from the viewer, which is the only side that knows its
     * own screen. */
    uint8_t match_screen;
    uint8_t match_confirmed;  /* the person has been told the screen goes dark */
    uint8_t reserved2[2];
} OynaHostConfig;

typedef struct OynaHostStatus {
    int32_t state;            /* OYNA_HOST_* */
    uint16_t port;
    uint8_t pairing_open;
    uint8_t paused;           /* ABI 6: oyna_host_set_paused; was reserved */
    uint32_t viewers;
    uint32_t trusted;
    uint32_t files_received;  /* files saved since the host started */
    uint32_t files_pending;   /* last transfer's count, until acked */
    uint32_t controlling;     /* ABI 6: viewers that may also control */
    int32_t controller_driver; /* ABI 10: OYNA_DRIVER_* */
    uint32_t pads_refused;    /* ABI 10: pads a viewer attached and we refused */
    uint32_t activated;       /* ABI 27: excludes unactivated pre-connects */
} OynaHostStatus;

/* ABI 11: 1 when the virtual display driver is installed and reachable, 0 when
 * it is not. */
int32_t oyna_virtual_display_available(void);

void *oyna_host_start(const OynaHostConfig *config, int32_t *out_error);
void oyna_host_stop(void *host);
void oyna_host_free(void *host);
int32_t oyna_host_status(const void *host, OynaHostStatus *out_status);
/* The controller driver's version when ready, or why it failed; empty when it
 * is missing. NUL-terminated, at most capacity-1 bytes plus the terminator. */
int32_t oyna_host_controller_driver_detail(const void *host, char *buffer,
                                           uintptr_t capacity);
int32_t oyna_host_allow_pairing(const void *host);
int32_t oyna_host_close_pairing(const void *host);
/* Retrieve the QR matrix from the active scan offer.
 * buffer is populated with 1 for dark modules and 0 for light modules (row-major).
 * side receives the matrix width (e.g. 29 or 33). */
typedef void OynaHostHandle;
int32_t oyna_host_scan_offer_qr(void *host, uint8_t *buffer, uintptr_t capacity, uint32_t *side);
int32_t oyna_host_trusted(const void *host, uint32_t *out_count);
/* Clear the pending file-received count after the shell shows it. */
int32_t oyna_host_ack_files(const void *host);
/* ABI 16: the name of the viewer on this PC now (the newest when several are),
 * NUL-terminated, at most capacity-1 bytes; empty when no one is watching.
 * A visitor with no trust record is "Guest". */
int32_t oyna_host_viewer_name(const void *host, char *buffer, uintptr_t capacity);
/* ABI 16: empty the list of past sessions in <device_dir>/sessions.json. */
int32_t oyna_host_clear_history(const void *host);
/* ABI 19: whether the trusted device with this 32-byte public key is
 * connected to this PC now; writes 1 or 0 to out_connected. A visitor
 * without a trust record never counts. */
int32_t oyna_host_device_connected(const void *host, const uint8_t *public_key,
                                   uint8_t *out_connected);
/* ABI 18: send files from this PC to the device connected now. paths holds
 * count NUL-terminated UTF-8 paths (1 to 256). On OYNA_OK the device's name is
 * written to name_buffer and the transfer runs in the session;
 * OYNA_ERROR_NOT_CONNECTED means no device is connected, and
 * OYNA_ERROR_NOT_AVAILABLE that a transfer is already running. */
int32_t oyna_host_send_files(const void *host, const char *const *paths, uint32_t count,
                             char *name_buffer, uintptr_t name_capacity);
#define OYNA_SEND_NONE 0
#define OYNA_SEND_DELIVERED 1
#define OYNA_SEND_NOT_DELIVERED 2
/* ABI 18: how the last transfer from this PC ended, once. out_state is one of
 * OYNA_SEND_*; with a result, buffer gets one sentence for the banner and the
 * result is forgotten. */
int32_t oyna_host_send_result(const void *host, char *buffer, uintptr_t capacity,
                              int32_t *out_state);
/* NUL-terminated engine error for the latest failure; writes at most
 * capacity-1 bytes plus the terminator. */
int32_t oyna_host_error(const void *host, char *buffer, uintptr_t capacity);

/* Host pause state (Phase 2 D5); oyna_host_set_paused is declared below. */
int32_t oyna_host_is_paused(const void *host, int32_t *out_paused);

/* --- Pause and the shell's own prompts (ABI 6) ---------------------------
 *
 * oyna_host_set_paused drops video and audio for every session until resumed;
 * viewers keep the last picture. Stopping the host clears it.
 *
 * With prompt callbacks registered, the consent question and the host's half
 * of pairing go to the shell instead of message boxes. Callbacks run on an
 * engine thread; post to the UI thread and return. Answer with
 * oyna_host_answer_prompt. An unanswered prompt times out in the engine (25 s
 * consent, 120 s pairing), on_cancel closes it, and it counts as a refusal.
 * Passing a null on_prompt restores message boxes and waits for a running
 * callback, so user_data may be freed once it returns.
 */

int32_t oyna_host_set_paused(const void *host, int32_t paused);

#define OYNA_PROMPT_CONSENT 0   /* peer = address; shapes, colors null; digits null
                                   or (ABI 19) the name a visitor gave itself */
#define OYNA_PROMPT_PAIRING 1   /* peer = name; digits = 6 ASCII; 4 shapes, 4 colors */
#define OYNA_PROMPT_REMEMBER 2  /* ABI 17: peer = address; digits as for CONSENT;
                                   rest null; YES remembers it */
#define OYNA_PROMPT_FILES 3     /* ABI 17: peer = address; digits = file list, one per
                                   line, "!!" lines mark risky ones; YES receives */

#define OYNA_PROMPT_DENY 0      /* consent answers */
#define OYNA_PROMPT_VIEW_ONLY 1
#define OYNA_PROMPT_CONTROL 2
#define OYNA_PROMPT_NO 0        /* pairing answers */
#define OYNA_PROMPT_YES 1       /* save one-to-one */
#define OYNA_PROMPT_ONCE 2      /* codes match; this visit only */
#define OYNA_PROMPT_MINE 3      /* codes match; add to My Devices */

typedef void (*OynaHostPromptCallback)(void *user_data, uint32_t id, int32_t kind,
                                       const char *peer, const char *digits,
                                       const uint8_t *shapes, const uint8_t *colors);
typedef void (*OynaHostPromptCancelCallback)(void *user_data, uint32_t id);

int32_t oyna_host_set_prompt_callbacks(OynaHostPromptCallback on_prompt,
                                       OynaHostPromptCancelCallback on_cancel,
                                       void *user_data);
int32_t oyna_host_answer_prompt(uint32_t id, int32_t answer);

/* ---- Drop (ABI 24) --------------------------------------------------------
 *
 * Files from one device to another with one gesture, outside any session, and
 * "Show my screen here". It has a port of its own, so it works while this PC is
 * not shared. Every rule about who may send is decided behind this ABI.
 *
 * Events come on Rust threads; copy what is needed, post to the UI thread and
 * return. oyna_drop_free waits for the running ones; never call it from one.
 */

#define OYNA_DROP_OFF 0      /* oyna_drop_set_receiving */
#define OYNA_DROP_KNOWN 1    /* My Devices and Saved */
#define OYNA_DROP_EVERYONE 2 /* everyone nearby for ten minutes, then KNOWN */

/* OynaDropEvent.kind. The fields a kind does not name are zero or null. */
#define OYNA_DROP_READY 1      /* the devices of oyna_drop_ready_at changed */
/* To this PC: */
#define OYNA_DROP_NEAR 10      /* a gesture started: peer, value = content,
                                  count, data = 16x16 RGB or nothing */
#define OYNA_DROP_GONE 11      /* the sender let go again */
#define OYNA_DROP_MOVED 12     /* through, offset, speed */
#define OYNA_DROP_PREVIEW 13   /* data = a small JPEG */
#define OYNA_DROP_OFFER 14     /* peer, count, total, text = names, risky; with
                                  ask it waits for oyna_drop_answer */
#define OYNA_DROP_PROGRESS 15  /* done of total bytes */
#define OYNA_DROP_SAVED 16     /* count, text = the names in the folder */
#define OYNA_DROP_SHOW 17      /* peer wants to show its screen here: ask */
#define OYNA_DROP_OPEN 18      /* after that yes: open text:port */
#define OYNA_DROP_ENDED 19     /* value = OYNA_DROP_END_* */
/* From this PC: */
#define OYNA_DROP_CONNECTED 30 /* peer */
#define OYNA_DROP_ACCEPTED 31
#define OYNA_DROP_SENDING 32   /* done of total bytes */
#define OYNA_DROP_SENT 33      /* count files saved there; 0 = yes to a screen */
#define OYNA_DROP_FAILED 34    /* value = OYNA_DROP_FAIL_* */

#define OYNA_DROP_END_SENDER_CANCELLED 0
#define OYNA_DROP_END_DECLINED 1
#define OYNA_DROP_END_NO_ANSWER 2
#define OYNA_DROP_END_REFUSED 3
#define OYNA_DROP_END_FAILED 4

#define OYNA_DROP_FAIL_UNREACHABLE 0
#define OYNA_DROP_FAIL_BAD_FILES 1
#define OYNA_DROP_FAIL_CANCELLED 2
#define OYNA_DROP_FAIL_DECLINED 3
#define OYNA_DROP_FAIL_NOT_ALLOWED 4
#define OYNA_DROP_FAIL_BUSY 5
#define OYNA_DROP_FAIL_TOO_LARGE 6
#define OYNA_DROP_FAIL_NO_SPACE 7
#define OYNA_DROP_FAIL_STOPPED 8

#define OYNA_DROP_STRANGER 2 /* peer_kind: 0 My Devices, 1 Saved, 2 not stored */

typedef struct OynaDropEvent {
    uint64_t id;          /* Drops from this PC and to it are counted apart */
    uint64_t done;
    uint64_t total;
    const uint8_t *peer_key; /* 32 bytes, proved by the other device */
    const char *peer_name;   /* a stranger's own word for itself */
    const char *text;        /* file names, one on each line, or an address */
    const uint8_t *data;
    uintptr_t data_len;
    int32_t kind;
    int32_t value;
    float through;
    float offset;
    float speed;
    uint16_t count;
    uint16_t port;
    uint8_t peer_kind;
    uint8_t ask;
    uint8_t risky;        /* a file could run something: warn */
    uint8_t reserved[5];
} OynaDropEvent;

typedef void (*OynaDropCallback)(void *user_data, const OynaDropEvent *event);

/* Files are saved into folder, which is made when the first one comes.
 * Receiving is off until oyna_drop_set_receiving. */
void *oyna_drop_start(const void *identity, const char *folder, OynaDropCallback callback,
                      void *user_data, int32_t *out_error);
/* Can take a few seconds. */
void oyna_drop_free(void *drop);
int32_t oyna_drop_set_receiving(const void *drop, int32_t receiving);

/* Keep both callbacks and user_data live until oyna_drop_free returns.
 * Copy borrowed bytes during the callback. Do not free from a callback. */
typedef struct OynaDrop OynaDrop;
typedef int32_t (*OynaClipboardLocal)(void *user_data, uint64_t *token, uint64_t *age_ms);
typedef int32_t (*OynaClipboardWrite)(void *user_data, const uint8_t *text, size_t len,
                                      uint64_t expected_token, const uint8_t *source_key);
int32_t oyna_drop_clipboard_start(const OynaDrop *drop, OynaClipboardLocal local,
                                  OynaClipboardWrite write, void *user_data);
int32_t oyna_drop_clipboard_set_active(const OynaDrop *drop, int32_t active);
int32_t oyna_drop_clipboard_copied(const OynaDrop *drop, const uint8_t *text, size_t len, uint64_t token);
int32_t oyna_drop_universal_clipboard(const OynaDrop *drop, const uint8_t *key);
int32_t oyna_drop_set_universal_clipboard(const OynaDrop *drop, const uint8_t *key, int32_t on);
/* The person added, renamed or removed a device. */
int32_t oyna_drop_refresh(const void *drop);
/* Devices that take a Drop now, by name; OYNA_ERROR_NOT_AVAILABLE after the
 * last. out_kind is 0 for My Devices and 1 for Saved. */
int32_t oyna_drop_ready_at(const void *drop, uint32_t index, uint8_t *out_key, char *name,
                           uintptr_t capacity, uint8_t *out_kind, uint8_t *out_platform);
int32_t oyna_drop_answer(const void *drop, uint64_t id, int32_t accept);
int32_t oyna_drop_cancel(const void *drop, uint64_t id);
/* Connects when the person picks a device, before the flick. */
int32_t oyna_drop_send_start(const void *drop, const uint8_t *key, uint64_t *out_id);
/* count 0 gives the gesture up. content: 0 files, 1 photos, 2 videos. grid is
 * null or 16x16 RGB. */
int32_t oyna_drop_send_near(const void *drop, uint64_t id, int32_t content, uint16_t count,
                            const uint8_t *grid);
int32_t oyna_drop_send_moved(const void *drop, uint64_t id, float through, float offset,
                             float speed);
/* A JPEG of at most 65536 bytes. */
int32_t oyna_drop_send_preview(const void *drop, uint64_t id, const uint8_t *jpeg,
                               uintptr_t len);
/* The flick: 1 to 256 paths. OYNA_ERROR_NOT_AVAILABLE: one can't be opened, and
 * nothing was offered. */
int32_t oyna_drop_send_files(const void *drop, uint64_t id, const char *const *paths,
                             uint32_t count);
/* Asks to open this PC's screen there; it is already shared on port. */
int32_t oyna_drop_send_show(const void *drop, uint64_t id, uint16_t port);
int32_t oyna_drop_send_cancel(const void *drop, uint64_t id);
/* Which device is nearest, from Bluetooth: seek when the sending screen opens,
 * heard for each service UUID (16 bytes, network order) with its strength, and
 * nearest until it returns OYNA_OK. It only suggests; the person sends. */
int32_t oyna_drop_seek(const void *drop);
int32_t oyna_drop_heard(const void *drop, const uint8_t *uuid, int16_t dbm);
int32_t oyna_drop_nearest(const void *drop, uint8_t *out_key);

/* The moment of a Drop on this screen, drawn into a swap chain for a
 * SwapChainPanel, with its sounds. One thread owns a stage. Lengths are points
 * from the top left corner. */
#define OYNA_DROP_SENDER 0
#define OYNA_DROP_RECEIVER 1

#define OYNA_DROP_APART 0    /* OynaDropFrame.phase */
#define OYNA_DROP_TOGETHER 1
#define OYNA_DROP_HELD 2
#define OYNA_DROP_FLYING 3
#define OYNA_DROP_LANDED 4

#define OYNA_DROP_CUE_MEET 2u   /* OynaDropFrame.cues, bits */
#define OYNA_DROP_CUE_SEND 16u  /* the flick: offer the files now */
#define OYNA_DROP_CUE_LAND 32u
#define OYNA_DROP_CUE_SAVED 64u
#define OYNA_DROP_CUE_BACK 128u

#define OYNA_DROP_ACT_NEAR 0     /* the other device is there */
#define OYNA_DROP_ACT_APART 1
#define OYNA_DROP_ACT_SEND 2     /* send without the gesture */
#define OYNA_DROP_ACT_OFFERED 3  /* receiver: offered and taken */
#define OYNA_DROP_ACT_RECEIVED 4 /* value, 0 to 1 */
#define OYNA_DROP_ACT_SAVED 5
#define OYNA_DROP_ACT_FAILED 6

#define OYNA_DROP_TOUCH_DOWN 0
#define OYNA_DROP_TOUCH_MOVE 1
#define OYNA_DROP_TOUCH_UP 2
#define OYNA_DROP_TOUCH_CANCEL 3

typedef struct OynaDropFrame {
    int32_t phase;
    uint32_t cues;
    float through;      /* with moved: for oyna_drop_send_moved */
    float offset;
    float speed;
    uint8_t moved;
    uint8_t would_send; /* letting go now would send */
    uint8_t still;      /* no more frames needed until something changes */
    uint8_t reserved;
} OynaDropFrame;

float oyna_drop_unit_mm(void);
void *oyna_drop_stage_new(int32_t side, int32_t calm, int32_t *out_error);
/* Take the swap chain out of the panel first. */
void oyna_drop_stage_free(void *stage);
/* Borrowed IDXGISwapChain1*; null when nothing can be drawn. */
void *oyna_drop_stage_swap_chain(void *stage);
/* scale: pixels in a point. unit: oyna_drop_unit_mm in points here. */
int32_t oyna_drop_stage_resize(void *stage, float width, float height, float scale, float unit);
/* Blue, green, red and an unused byte; at most 4096 a side. 16x16 are only its
 * colours. */
int32_t oyna_drop_stage_photo(void *stage, const uint8_t *bgra, uint32_t width, uint32_t height);
/* time: seconds since the stage opened. Returns 1 when a press took the photo. */
int32_t oyna_drop_stage_touch(void *stage, int32_t action, float x, float y, float time);
int32_t oyna_drop_stage_act(void *stage, int32_t act, float value);
int32_t oyna_drop_stage_moved(void *stage, float through, float offset, float speed);
/* Draws the next frame. OYNA_ERROR_NOT_AVAILABLE: the graphics driver
 * restarted; give the panel the new swap chain. The frame still counts. */
int32_t oyna_drop_stage_frame(void *stage, float dt, OynaDropFrame *out_frame);

#ifdef __cplusplus
}
#endif

#endif /* OYNA_WIN_FFI_H */
