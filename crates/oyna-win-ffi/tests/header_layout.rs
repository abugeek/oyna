//! Pins the C ABI in `include/oyna_win_ffi.h`.
//!
//! The header is maintained by hand so the C# app has no generated-bindings
//! step. These assertions are the safe side of that trade: a field reorder, a
//! changed integer width or a new field that forgets the header fails here
//! before it becomes a marshalling crash in WinUI.

#![allow(unsafe_code)]

use std::mem::{align_of, offset_of, size_of};

use oyna_win_ffi::{
    OYNA_AUTH_DEVICE, OYNA_AUTH_ONE_OFF, OYNA_AUTH_PINNED, OYNA_AUTH_PLAIN, OYNA_CODEC_AV1,
    OYNA_CODEC_H264, OYNA_CODEC_HEVC, OYNA_CODEC_MASK_ALL, OYNA_ERROR_INTERNAL,
    OYNA_ERROR_INVALID_ARGUMENT, OYNA_ERROR_NOT_AVAILABLE, OYNA_ERROR_NOT_CONNECTED,
    OYNA_HOST_FAILED, OYNA_HOST_RUNNING, OYNA_HOST_STOPPED, OYNA_HOST_STOPPING, OYNA_MODE_DESK,
    OYNA_MODE_GAME, OYNA_MODE_SOURCE_AUTO, OYNA_MODE_SOURCE_CONTROLLER,
    OYNA_MODE_SOURCE_FULLSCREEN, OYNA_MODE_SOURCE_MANUAL, OYNA_MOUSE_DOWN, OYNA_MOUSE_MOVE,
    OYNA_MOUSE_RELATIVE, OYNA_MOUSE_SCROLL, OYNA_MOUSE_UP, OYNA_OK, OYNA_PAD_KIND_GENERIC,
    OYNA_PAD_KIND_PLAYSTATION, OYNA_PAD_KIND_SWITCH, OYNA_PAD_KIND_TOUCH, OYNA_PAD_KIND_XBOX,
    OYNA_PAIR_ACCEPT, OYNA_PAIR_ACCEPT_MINE, OYNA_PAIR_ACCEPT_ONCE, OYNA_PAIR_ENTER_CODE,
    OYNA_PAIR_REJECT, OYNA_PAIRING_DECLINED, OYNA_PAIRING_FAILED, OYNA_PAIRING_PAIRED,
    OYNA_PAIRING_PAIRED_MINE, OYNA_PAIRING_PAIRED_ONCE, OYNA_PROMPT_CONSENT, OYNA_PROMPT_CONTROL,
    OYNA_PROMPT_DENY, OYNA_PROMPT_FILES, OYNA_PROMPT_MINE, OYNA_PROMPT_NO, OYNA_PROMPT_ONCE,
    OYNA_PROMPT_PAIRING, OYNA_PROMPT_REMEMBER, OYNA_PROMPT_VIEW_ONLY, OYNA_PROMPT_YES,
    OYNA_STATE_CLOSED, OYNA_STATE_CONNECTING, OYNA_STATE_FAILED, OYNA_STATE_STREAMING,
    OYNA_TRANSPORT_TCP, OYNA_TRANSPORT_UDP, OYNA_WIN_FFI_ABI_VERSION, OynaAccessUnit,
    OynaAudioPacket, OynaConnectRequest, OynaDropEvent, OynaDropFrame, OynaFileProgress,
    OynaHostConfig, OynaHostRecord, OynaHostStatus, OynaMediaPathStats, OynaMetrics,
    OynaPresenterStats, OynaSessionCallbacks, OynaStreamInfo,
};

#[test]
fn the_abi_version_is_the_one_in_the_header() {
    assert_eq!(OYNA_WIN_FFI_ABI_VERSION, 27);
    assert_eq!(
        oyna_win_ffi::oyna_win_ffi_abi_version(),
        OYNA_WIN_FFI_ABI_VERSION
    );
}

#[test]
fn the_header_carries_the_same_abi_version_and_the_new_surface() {
    // The header is hand-maintained, so the define and the declarations are
    // compared with the crate here: a bump that forgets one side fails before
    // the shell refuses to load the DLL.
    let header = include_str!("../include/oyna_win_ffi.h");
    let define = header
        .lines()
        .find(|line| line.starts_with("#define OYNA_WIN_FFI_ABI_VERSION"))
        .expect("the header defines the ABI version");
    assert_eq!(
        define.trim(),
        format!("#define OYNA_WIN_FFI_ABI_VERSION {OYNA_WIN_FFI_ABI_VERSION}u")
    );
    for declaration in [
        "oyna_drop_claim",
        "oyna_session_mark",
        "oyna_enable_marks",
        "oyna_take_mark",
        "oyna_drop_command",
        "oyna_drop_next",
        "oyna_drop_release",
        "OynaCursorCapturedCallback",
        "on_cursor_captured",
        "oyna_session_cursor_captured",
        "oyna_auto_relative",
        "oyna_identity_trusted_count",
        "oyna_identity_trusted_get",
        "oyna_identity_revoke",
        "oyna_identity_device_name",
        "oyna_identity_set_device_name",
        "oyna_identity_has_chosen_name",
        "oyna_identity_trusted_meta",
        "oyna_identity_set_ask_each_time",
        "oyna_identity_set_permissions",
        "oyna_identity_set_nickname",
        "oyna_identity_promote_to_mine",
        "oyna_identity_wake",
        "oyna_identity_my_devices_soft_cap",
        "oyna_pairing_was_downgraded",
        "oyna_session_display_count",
        "oyna_session_display_at",
        "oyna_host_viewer_name",
        "oyna_host_clear_history",
        "oyna_host_device_connected",
        "oyna_thumbnail_fetch",
        "#define OYNA_THUMBNAIL_MAX_SIDE 1920u",
        "oyna_host_send_files",
        "oyna_host_send_result",
        "#define OYNA_SEND_NONE 0",
        "#define OYNA_SEND_DELIVERED 1",
        "#define OYNA_SEND_NOT_DELIVERED 2",
        "oyna_drop_start",
        "oyna_drop_free",
        "oyna_drop_set_receiving",
        "oyna_drop_refresh",
        "oyna_drop_ready_at",
        "oyna_drop_answer",
        "oyna_drop_cancel",
        "oyna_drop_send_start",
        "oyna_drop_send_near",
        "oyna_drop_send_moved",
        "oyna_drop_send_preview",
        "oyna_drop_send_files",
        "oyna_drop_send_show",
        "oyna_drop_send_cancel",
        "oyna_drop_seek",
        "oyna_drop_heard",
        "oyna_drop_nearest",
        "oyna_drop_unit_mm",
        "oyna_drop_stage_new",
        "oyna_drop_stage_free",
        "oyna_drop_stage_swap_chain",
        "oyna_drop_stage_resize",
        "oyna_drop_stage_photo",
        "oyna_drop_stage_touch",
        "oyna_drop_stage_act",
        "oyna_drop_stage_moved",
        "oyna_drop_stage_frame",
    ] {
        assert!(
            header.contains(declaration),
            "the header is missing {declaration}"
        );
    }
}

#[test]
fn error_and_state_values_match_the_header() {
    assert_eq!(OYNA_OK, 0);
    assert_eq!(OYNA_ERROR_INVALID_ARGUMENT, 1);
    assert_eq!(OYNA_ERROR_NOT_AVAILABLE, 2);
    assert_eq!(OYNA_ERROR_NOT_CONNECTED, 3);
    assert_eq!(OYNA_ERROR_INTERNAL, 4);
    assert_eq!(OYNA_STATE_CONNECTING, 1);
    assert_eq!(OYNA_STATE_STREAMING, 2);
    assert_eq!(OYNA_STATE_CLOSED, 3);
    assert_eq!(OYNA_STATE_FAILED, 4);
    assert_eq!(OYNA_AUTH_PLAIN, 0);
    assert_eq!(OYNA_AUTH_DEVICE, 1);
    assert_eq!(OYNA_AUTH_ONE_OFF, 2);
    assert_eq!(OYNA_AUTH_PINNED, 3);
    assert_eq!(OYNA_TRANSPORT_TCP, 0);
    assert_eq!(OYNA_TRANSPORT_UDP, 1);
    assert_eq!(OYNA_CODEC_H264, 1);
    assert_eq!(OYNA_CODEC_HEVC, 2);
    assert_eq!(OYNA_CODEC_AV1, 3);
    assert_eq!(OYNA_CODEC_MASK_ALL, 7);
    assert_eq!(OYNA_MOUSE_MOVE, 0);
    assert_eq!(OYNA_MOUSE_DOWN, 1);
    assert_eq!(OYNA_MOUSE_UP, 2);
    assert_eq!(OYNA_MOUSE_SCROLL, 3);
    assert_eq!(OYNA_MOUSE_RELATIVE, 4);
    assert_eq!(OYNA_PAD_KIND_XBOX, 0);
    assert_eq!(OYNA_PAD_KIND_PLAYSTATION, 1);
    assert_eq!(OYNA_PAD_KIND_SWITCH, 2);
    assert_eq!(OYNA_PAD_KIND_GENERIC, 3);
    assert_eq!(OYNA_PAD_KIND_TOUCH, 4);
    assert_eq!(OYNA_MODE_DESK, 0);
    assert_eq!(OYNA_MODE_GAME, 1);
    assert_eq!(OYNA_MODE_SOURCE_MANUAL, 0);
    assert_eq!(OYNA_MODE_SOURCE_CONTROLLER, 1);
    assert_eq!(OYNA_MODE_SOURCE_FULLSCREEN, 2);
    assert_eq!(OYNA_MODE_SOURCE_AUTO, 3);
}

#[test]
fn host_record_matches_the_header() {
    assert_eq!(size_of::<OynaHostRecord>(), 40);
    assert_eq!(align_of::<OynaHostRecord>(), 8);
    assert_eq!(offset_of!(OynaHostRecord, name), 0);
    assert_eq!(offset_of!(OynaHostRecord, host), 8);
    assert_eq!(offset_of!(OynaHostRecord, role), 16);
    assert_eq!(offset_of!(OynaHostRecord, security), 24);
    assert_eq!(offset_of!(OynaHostRecord, port), 32);
    assert_eq!(offset_of!(OynaHostRecord, reserved), 34);
}

#[test]
fn connect_request_matches_the_header() {
    assert_eq!(size_of::<OynaConnectRequest>(), 40);
    assert_eq!(align_of::<OynaConnectRequest>(), 8);
    assert_eq!(offset_of!(OynaConnectRequest, host), 0);
    assert_eq!(offset_of!(OynaConnectRequest, pairing_code), 8);
    assert_eq!(offset_of!(OynaConnectRequest, port), 16);
    assert_eq!(offset_of!(OynaConnectRequest, width), 18);
    assert_eq!(offset_of!(OynaConnectRequest, height), 20);
    assert_eq!(offset_of!(OynaConnectRequest, fps), 22);
    assert_eq!(offset_of!(OynaConnectRequest, bitrate_kbps), 24);
    assert_eq!(offset_of!(OynaConnectRequest, auth), 28);
    assert_eq!(offset_of!(OynaConnectRequest, quality), 32);
    assert_eq!(offset_of!(OynaConnectRequest, transport), 33);
    assert_eq!(offset_of!(OynaConnectRequest, codec), 34);
    assert_eq!(offset_of!(OynaConnectRequest, codec_mask), 35);
}

#[test]
fn stream_info_matches_the_header() {
    assert_eq!(size_of::<OynaStreamInfo>(), 28);
    assert_eq!(align_of::<OynaStreamInfo>(), 4);
    assert_eq!(offset_of!(OynaStreamInfo, display_id), 0);
    assert_eq!(offset_of!(OynaStreamInfo, width), 4);
    assert_eq!(offset_of!(OynaStreamInfo, height), 6);
    assert_eq!(offset_of!(OynaStreamInfo, fps), 8);
    assert_eq!(offset_of!(OynaStreamInfo, udp_source_port), 10);
    assert_eq!(offset_of!(OynaStreamInfo, point_width), 12);
    assert_eq!(offset_of!(OynaStreamInfo, point_height), 16);
    assert_eq!(offset_of!(OynaStreamInfo, codec), 20);
    assert_eq!(offset_of!(OynaStreamInfo, encrypted), 21);
    assert_eq!(offset_of!(OynaStreamInfo, transport), 22);
    assert_eq!(offset_of!(OynaStreamInfo, input_space), 23);
    assert_eq!(offset_of!(OynaStreamInfo, uplink_nack), 24);
    assert_eq!(offset_of!(OynaStreamInfo, reserved), 25);
}

#[test]
fn access_unit_matches_the_header() {
    assert_eq!(size_of::<OynaAccessUnit>(), 32);
    assert_eq!(align_of::<OynaAccessUnit>(), 8);
    assert_eq!(offset_of!(OynaAccessUnit, pts_us), 0);
    assert_eq!(offset_of!(OynaAccessUnit, data), 8);
    assert_eq!(offset_of!(OynaAccessUnit, len), 16);
    assert_eq!(offset_of!(OynaAccessUnit, keyframe), 24);
    assert_eq!(offset_of!(OynaAccessUnit, reserved), 25);
}

#[test]
fn audio_packet_matches_the_header() {
    assert_eq!(size_of::<OynaAudioPacket>(), 40);
    assert_eq!(align_of::<OynaAudioPacket>(), 8);
    assert_eq!(offset_of!(OynaAudioPacket, pts_us), 0);
    assert_eq!(offset_of!(OynaAudioPacket, data), 8);
    assert_eq!(offset_of!(OynaAudioPacket, len), 16);
    assert_eq!(offset_of!(OynaAudioPacket, sample_rate), 24);
    assert_eq!(offset_of!(OynaAudioPacket, lost_before), 28);
    assert_eq!(offset_of!(OynaAudioPacket, samples_per_frame), 32);
    assert_eq!(offset_of!(OynaAudioPacket, channels), 34);
    assert_eq!(offset_of!(OynaAudioPacket, encoding), 35);
}

#[test]
fn metrics_match_the_header() {
    assert_eq!(size_of::<OynaMetrics>(), 88);
    assert_eq!(align_of::<OynaMetrics>(), 8);
    macro_rules! assert_offset {
        ($field:ident, $expected:expr) => {
            assert_eq!(
                offset_of!(OynaMetrics, $field),
                $expected,
                stringify!($field)
            );
        };
    }
    assert_offset!(rtt_ms, 0);
    assert_offset!(encode_ms, 8);
    assert_offset!(transit_ms, 16);
    assert_offset!(capture_age_ms, 24);
    assert_offset!(rtt_p95_ms, 32);
    assert_offset!(encode_p95_ms, 40);
    assert_offset!(transit_p95_ms, 48);
    assert_offset!(capture_age_p95_ms, 56);
    assert_offset!(packet_loss_pct, 64);
    assert_offset!(packet_loss_p95_pct, 72);
    assert_offset!(pongs, 80);
}

#[test]
fn media_path_stats_match_the_header() {
    assert_eq!(size_of::<OynaMediaPathStats>(), 96);
    assert_eq!(align_of::<OynaMediaPathStats>(), 8);
    macro_rules! assert_offset {
        ($field:ident, $expected:expr) => {
            assert_eq!(
                offset_of!(OynaMediaPathStats, $field),
                $expected,
                stringify!($field)
            );
        };
    }
    assert_offset!(cpu_pixel_bytes, 0);
    assert_offset!(gpu_copies, 8);
    assert_offset!(blocking_waits, 16);
    assert_offset!(bitstream_bytes, 24);
    assert_offset!(allocations, 32);
    assert_offset!(frames_waiting_for_present, 40);
    assert_offset!(reserved, 44);
    assert_offset!(dropped_frames, 48);
    assert_offset!(audio_underruns, 56);
    assert_offset!(decode_ms, 64);
    assert_offset!(present_latency_ms, 72);
    assert_offset!(present_jitter_ms, 80);
    assert_offset!(presentation_gaps, 88);
}

#[test]
fn file_progress_matches_the_header() {
    assert_eq!(size_of::<OynaFileProgress>(), 40);
    assert_eq!(align_of::<OynaFileProgress>(), 8);
    assert_eq!(offset_of!(OynaFileProgress, transfer_id), 0);
    assert_eq!(offset_of!(OynaFileProgress, state), 4);
    assert_eq!(offset_of!(OynaFileProgress, outcome), 8);
    assert_eq!(offset_of!(OynaFileProgress, files), 12);
    assert_eq!(offset_of!(OynaFileProgress, total_bytes), 16);
    assert_eq!(offset_of!(OynaFileProgress, sent_bytes), 24);
    assert_eq!(offset_of!(OynaFileProgress, written_bytes), 32);
}

#[test]
fn session_callbacks_match_the_header() {
    assert_eq!(size_of::<OynaSessionCallbacks>(), 88);
    assert_eq!(align_of::<OynaSessionCallbacks>(), 8);
    assert_eq!(offset_of!(OynaSessionCallbacks, on_state), 0);
    assert_eq!(offset_of!(OynaSessionCallbacks, on_info), 8);
    assert_eq!(offset_of!(OynaSessionCallbacks, on_video), 16);
    assert_eq!(offset_of!(OynaSessionCallbacks, on_audio), 24);
    assert_eq!(offset_of!(OynaSessionCallbacks, on_clipboard), 32);
    assert_eq!(offset_of!(OynaSessionCallbacks, on_notice), 40);
    assert_eq!(offset_of!(OynaSessionCallbacks, on_rumble), 48);
    assert_eq!(offset_of!(OynaSessionCallbacks, on_mode), 56);
    assert_eq!(offset_of!(OynaSessionCallbacks, on_cursor_captured), 64);
    assert_eq!(offset_of!(OynaSessionCallbacks, on_clipboard_picture), 72);
    assert_eq!(offset_of!(OynaSessionCallbacks, user_data), 80);
}

#[test]
fn presenter_stats_match_the_header() {
    assert_eq!(size_of::<OynaPresenterStats>(), 56);
    assert_eq!(align_of::<OynaPresenterStats>(), 8);
    assert_eq!(offset_of!(OynaPresenterStats, frames), 0);
    assert_eq!(offset_of!(OynaPresenterStats, decoded), 8);
    assert_eq!(offset_of!(OynaPresenterStats, presented), 16);
    assert_eq!(offset_of!(OynaPresenterStats, failures), 24);
    assert_eq!(offset_of!(OynaPresenterStats, status), 32);
    assert_eq!(offset_of!(OynaPresenterStats, needs_keyframe), 36);
    assert_eq!(offset_of!(OynaPresenterStats, reserved), 37);
    assert_eq!(offset_of!(OynaPresenterStats, first_decoded_qpc), 40);
    assert_eq!(offset_of!(OynaPresenterStats, first_present_qpc), 48);
}

#[test]
fn a_non_windows_build_reports_no_presenter() {
    if cfg!(windows) {
        assert_eq!(oyna_win_ffi::oyna_presenter_supported(), 1);
    } else {
        assert_eq!(oyna_win_ffi::oyna_presenter_supported(), 0);
    }
}

#[test]
fn host_constants_match_the_header() {
    assert_eq!(OYNA_HOST_STOPPED, 0);
    assert_eq!(OYNA_HOST_RUNNING, 1);
    assert_eq!(OYNA_HOST_FAILED, 2);
    assert_eq!(OYNA_HOST_STOPPING, 3);
}

#[test]
fn prompt_constants_match_the_header() {
    assert_eq!(OYNA_PROMPT_CONSENT, 0);
    assert_eq!(OYNA_PROMPT_PAIRING, 1);
    assert_eq!(OYNA_PROMPT_REMEMBER, 2);
    assert_eq!(OYNA_PROMPT_FILES, 3);
    assert_eq!(OYNA_PROMPT_DENY, 0);
    assert_eq!(OYNA_PROMPT_VIEW_ONLY, 1);
    assert_eq!(OYNA_PROMPT_CONTROL, 2);
    assert_eq!(OYNA_PROMPT_NO, 0);
    assert_eq!(OYNA_PROMPT_YES, 1);
    assert_eq!(OYNA_PROMPT_ONCE, 2);
    assert_eq!(OYNA_PROMPT_MINE, 3);
    assert_eq!(OYNA_PAIR_ACCEPT, 0);
    assert_eq!(OYNA_PAIR_REJECT, 1);
    assert_eq!(OYNA_PAIR_ENTER_CODE, 2);
    assert_eq!(OYNA_PAIR_ACCEPT_ONCE, 3);
    assert_eq!(OYNA_PAIR_ACCEPT_MINE, 4);
    assert_eq!(OYNA_PAIRING_PAIRED, 0);
    assert_eq!(OYNA_PAIRING_FAILED, 1);
    assert_eq!(OYNA_PAIRING_DECLINED, 2);
    assert_eq!(OYNA_PAIRING_PAIRED_ONCE, 3);
    assert_eq!(OYNA_PAIRING_PAIRED_MINE, 4);
}

#[test]
fn host_config_matches_the_header() {
    assert_eq!(size_of::<OynaHostConfig>(), 40);
    assert_eq!(align_of::<OynaHostConfig>(), 8);
    assert_eq!(offset_of!(OynaHostConfig, port), 0);
    assert_eq!(offset_of!(OynaHostConfig, fps), 2);
    assert_eq!(offset_of!(OynaHostConfig, bitrate_kbps), 4);
    assert_eq!(offset_of!(OynaHostConfig, view_only), 8);
    assert_eq!(offset_of!(OynaHostConfig, allow_pairing), 9);
    assert_eq!(offset_of!(OynaHostConfig, reserved), 10);
    assert_eq!(offset_of!(OynaHostConfig, device_dir), 16);
    assert_eq!(offset_of!(OynaHostConfig, instance_name), 24);
    // ABI 11: match the viewer's screen.
    assert_eq!(offset_of!(OynaHostConfig, match_screen), 32);
    assert_eq!(offset_of!(OynaHostConfig, match_confirmed), 33);
    assert_eq!(offset_of!(OynaHostConfig, reserved2), 34);
}

#[test]
fn host_status_matches_the_header() {
    assert_eq!(size_of::<OynaHostStatus>(), 40);
    assert_eq!(align_of::<OynaHostStatus>(), 4);
    assert_eq!(offset_of!(OynaHostStatus, state), 0);
    assert_eq!(offset_of!(OynaHostStatus, port), 4);
    assert_eq!(offset_of!(OynaHostStatus, pairing_open), 6);
    assert_eq!(offset_of!(OynaHostStatus, paused), 7);
    assert_eq!(offset_of!(OynaHostStatus, viewers), 8);
    assert_eq!(offset_of!(OynaHostStatus, trusted), 12);
    assert_eq!(offset_of!(OynaHostStatus, files_received), 16);
    assert_eq!(offset_of!(OynaHostStatus, files_pending), 20);
    assert_eq!(offset_of!(OynaHostStatus, controlling), 24);
    assert_eq!(offset_of!(OynaHostStatus, controller_driver), 28);
    assert_eq!(offset_of!(OynaHostStatus, pads_refused), 32);
    assert_eq!(offset_of!(OynaHostStatus, activated), 36);
}

#[test]
fn new_phase_2_abi_functions_exist_and_validate_null() {
    // SAFETY: passing null to test parameter validation on the C ABI surface.
    unsafe {
        assert_eq!(
            oyna_win_ffi::oyna_session_send_touch(std::ptr::null_mut(), 0, 0, 0, 0, 0, 0, 0),
            OYNA_ERROR_INVALID_ARGUMENT
        );
        assert_eq!(
            oyna_win_ffi::oyna_session_send_pen(std::ptr::null_mut(), 0, 0, 0, 0, 0, 0, 0),
            OYNA_ERROR_INVALID_ARGUMENT
        );
        assert_eq!(
            oyna_win_ffi::oyna_session_set_paused(std::ptr::null_mut(), 1),
            OYNA_ERROR_INVALID_ARGUMENT
        );
        assert_eq!(
            oyna_win_ffi::oyna_session_is_paused(std::ptr::null(), std::ptr::null_mut()),
            OYNA_ERROR_INVALID_ARGUMENT
        );
        assert_eq!(
            oyna_win_ffi::oyna_session_is_preconnected(std::ptr::null(), std::ptr::null_mut()),
            OYNA_ERROR_INVALID_ARGUMENT
        );
        assert_eq!(
            oyna_win_ffi::oyna_session_activate(std::ptr::null_mut()),
            OYNA_ERROR_INVALID_ARGUMENT
        );
        assert_eq!(
            oyna_win_ffi::oyna_session_trigger_tcp_fallback(std::ptr::null_mut()),
            OYNA_ERROR_INVALID_ARGUMENT
        );
        assert_eq!(
            oyna_win_ffi::oyna_host_set_paused(std::ptr::null_mut(), 1),
            OYNA_ERROR_INVALID_ARGUMENT
        );
        assert_eq!(
            oyna_win_ffi::oyna_host_is_paused(std::ptr::null(), std::ptr::null_mut()),
            OYNA_ERROR_INVALID_ARGUMENT
        );
        assert_eq!(
            oyna_win_ffi::oyna_host_scan_offer_qr(
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                0,
                std::ptr::null_mut()
            ),
            OYNA_ERROR_INVALID_ARGUMENT
        );
        assert_eq!(
            oyna_win_ffi::oyna_session_pre_connect(std::ptr::null(), std::ptr::null()),
            OYNA_ERROR_INVALID_ARGUMENT
        );
        assert_eq!(oyna_win_ffi::oyna_session_cancel_pre_connect(), OYNA_OK);
        assert_eq!(
            oyna_win_ffi::oyna_identity_trusted_count(std::ptr::null(), std::ptr::null_mut()),
            OYNA_ERROR_INVALID_ARGUMENT
        );
        assert_eq!(
            oyna_win_ffi::oyna_identity_trusted_get(
                std::ptr::null(),
                0,
                std::ptr::null_mut(),
                0,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut()
            ),
            OYNA_ERROR_INVALID_ARGUMENT
        );
        assert_eq!(
            oyna_win_ffi::oyna_identity_revoke(std::ptr::null(), std::ptr::null()),
            OYNA_ERROR_INVALID_ARGUMENT
        );
        assert_eq!(
            oyna_win_ffi::oyna_identity_device_name(std::ptr::null(), std::ptr::null_mut(), 0),
            OYNA_ERROR_INVALID_ARGUMENT
        );
        assert_eq!(
            oyna_win_ffi::oyna_identity_set_device_name(std::ptr::null(), std::ptr::null()),
            OYNA_ERROR_INVALID_ARGUMENT
        );
        assert_eq!(
            oyna_win_ffi::oyna_identity_has_chosen_name(std::ptr::null(), std::ptr::null_mut()),
            OYNA_ERROR_INVALID_ARGUMENT
        );
        assert_eq!(
            oyna_win_ffi::oyna_identity_trusted_meta(
                std::ptr::null(),
                0,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                0
            ),
            OYNA_ERROR_INVALID_ARGUMENT
        );
        assert_eq!(
            oyna_win_ffi::oyna_identity_set_ask_each_time(std::ptr::null(), std::ptr::null(), 0),
            OYNA_ERROR_INVALID_ARGUMENT
        );
        assert_eq!(
            oyna_win_ffi::oyna_identity_set_permissions(std::ptr::null(), std::ptr::null(), 0),
            OYNA_ERROR_INVALID_ARGUMENT
        );
        assert_eq!(
            oyna_win_ffi::oyna_identity_set_nickname(
                std::ptr::null(),
                std::ptr::null(),
                std::ptr::null()
            ),
            OYNA_ERROR_INVALID_ARGUMENT
        );
        assert_eq!(
            oyna_win_ffi::oyna_identity_promote_to_mine(std::ptr::null(), std::ptr::null()),
            OYNA_ERROR_INVALID_ARGUMENT
        );
        assert_eq!(
            oyna_win_ffi::oyna_identity_wake(
                std::ptr::null(),
                std::ptr::null(),
                std::ptr::null_mut()
            ),
            OYNA_ERROR_INVALID_ARGUMENT
        );
        assert_eq!(oyna_win_ffi::oyna_identity_my_devices_soft_cap(), 8);
        assert_eq!(
            oyna_win_ffi::oyna_pairing_was_downgraded(std::ptr::null()),
            0
        );
    }
}

#[test]
fn drop_events_and_frames_match_the_header() {
    assert_eq!(size_of::<OynaDropEvent>(), 96);
    assert_eq!(align_of::<OynaDropEvent>(), 8);
    macro_rules! assert_offset {
        ($type:ident, $field:ident, $expected:expr) => {
            assert_eq!(offset_of!($type, $field), $expected, stringify!($field));
        };
    }
    assert_offset!(OynaDropEvent, id, 0);
    assert_offset!(OynaDropEvent, done, 8);
    assert_offset!(OynaDropEvent, total, 16);
    assert_offset!(OynaDropEvent, peer_key, 24);
    assert_offset!(OynaDropEvent, peer_name, 32);
    assert_offset!(OynaDropEvent, text, 40);
    assert_offset!(OynaDropEvent, data, 48);
    assert_offset!(OynaDropEvent, data_len, 56);
    assert_offset!(OynaDropEvent, kind, 64);
    assert_offset!(OynaDropEvent, value, 68);
    assert_offset!(OynaDropEvent, through, 72);
    assert_offset!(OynaDropEvent, offset, 76);
    assert_offset!(OynaDropEvent, speed, 80);
    assert_offset!(OynaDropEvent, count, 84);
    assert_offset!(OynaDropEvent, port, 86);
    assert_offset!(OynaDropEvent, peer_kind, 88);
    assert_offset!(OynaDropEvent, ask, 89);
    assert_offset!(OynaDropEvent, risky, 90);
    assert_offset!(OynaDropEvent, reserved, 91);

    assert_eq!(size_of::<OynaDropFrame>(), 24);
    assert_offset!(OynaDropFrame, phase, 0);
    assert_offset!(OynaDropFrame, cues, 4);
    assert_offset!(OynaDropFrame, through, 8);
    assert_offset!(OynaDropFrame, offset, 12);
    assert_offset!(OynaDropFrame, speed, 16);
    assert_offset!(OynaDropFrame, moved, 20);
    assert_offset!(OynaDropFrame, would_send, 21);
    assert_offset!(OynaDropFrame, still, 22);
}

/// Every `OYNA_DROP_*` number in the header is the crate's.
#[test]
fn drop_numbers_match_the_header() {
    let header = include_str!("../include/oyna_win_ffi.h");
    let written: std::collections::BTreeMap<&str, i64> = header
        .lines()
        .filter_map(|line| {
            let (name, rest) = line
                .strip_prefix("#define ")?
                .split_once(char::is_whitespace)?;
            let number = rest.split_whitespace().next()?.trim_end_matches('u');
            Some((name, number.parse().ok()?))
        })
        .filter(|(name, _)| name.starts_with("OYNA_DROP_"))
        .collect();
    let mut known = std::collections::BTreeMap::new();
    macro_rules! same {
        ($($name:ident)*) => {
            $(known.insert(stringify!($name), i64::from(oyna_win_ffi::$name));)*
        };
    }
    same!(
        OYNA_DROP_OFF
        OYNA_DROP_KNOWN
        OYNA_DROP_EVERYONE
        OYNA_DROP_READY
        OYNA_DROP_NEAR
        OYNA_DROP_GONE
        OYNA_DROP_MOVED
        OYNA_DROP_PREVIEW
        OYNA_DROP_OFFER
        OYNA_DROP_PROGRESS
        OYNA_DROP_SAVED
        OYNA_DROP_SHOW
        OYNA_DROP_OPEN
        OYNA_DROP_ENDED
        OYNA_DROP_CONNECTED
        OYNA_DROP_ACCEPTED
        OYNA_DROP_SENDING
        OYNA_DROP_SENT
        OYNA_DROP_FAILED
        OYNA_DROP_END_SENDER_CANCELLED
        OYNA_DROP_END_DECLINED
        OYNA_DROP_END_NO_ANSWER
        OYNA_DROP_END_REFUSED
        OYNA_DROP_END_FAILED
        OYNA_DROP_FAIL_UNREACHABLE
        OYNA_DROP_FAIL_BAD_FILES
        OYNA_DROP_FAIL_CANCELLED
        OYNA_DROP_FAIL_DECLINED
        OYNA_DROP_FAIL_NOT_ALLOWED
        OYNA_DROP_FAIL_BUSY
        OYNA_DROP_FAIL_TOO_LARGE
        OYNA_DROP_FAIL_NO_SPACE
        OYNA_DROP_FAIL_STOPPED
        OYNA_DROP_STRANGER
        OYNA_DROP_SENDER
        OYNA_DROP_RECEIVER
        OYNA_DROP_APART
        OYNA_DROP_TOGETHER
        OYNA_DROP_HELD
        OYNA_DROP_FLYING
        OYNA_DROP_LANDED
        OYNA_DROP_CUE_MEET
        OYNA_DROP_CUE_SEND
        OYNA_DROP_CUE_LAND
        OYNA_DROP_CUE_SAVED
        OYNA_DROP_CUE_BACK
        OYNA_DROP_ACT_NEAR
        OYNA_DROP_ACT_APART
        OYNA_DROP_ACT_SEND
        OYNA_DROP_ACT_OFFERED
        OYNA_DROP_ACT_RECEIVED
        OYNA_DROP_ACT_SAVED
        OYNA_DROP_ACT_FAILED
        OYNA_DROP_TOUCH_DOWN
        OYNA_DROP_TOUCH_MOVE
        OYNA_DROP_TOUCH_UP
        OYNA_DROP_TOUCH_CANCEL
    );
    assert_eq!(written, known);
}
