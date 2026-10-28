use super::nvenc_config::RC_AVERAGE_BIT_RATE_INDEX;
use super::nvenc_config::RC_BIT_FIELDS_INDEX;
use super::nvenc_config::RC_ENABLE_LOOKAHEAD_BIT;
use super::nvenc_config::RC_MAX_BIT_RATE_INDEX;
use super::nvenc_config::RC_VBV_BUFFER_SIZE_INDEX;
use super::nvenc_config::RC_VBV_INITIAL_DELAY_INDEX;
use super::nvenc_config::RC_ZERO_REORDER_DELAY_BIT;
use super::nvenc_config::configure_rate_control;
use super::nvenc_config::encoder_profile;
use super::nvenc_config::handle_nvenc_picture_result;
use super::nvenc_config::nvenc_codec_guid;
use super::nvenc_config::vbv_buffer_bits;
use super::pipeline::SessionPipeline;
use super::pipeline::next_pipeline_wait_ms;
use super::pipeline::pipeline_deadline_us;
use super::wgc::WgcCapture;
use super::wgc::start_wgc;
use super::wgc_record::WGC_RECORD_HEADER;
use super::wgc_record::read_frame_record;
use super::wgc_record::write_frame_record;
use super::*;
use nvenc::session::InitParams;
use nvenc::session::Session;
use nvenc::sys::enums::NVencBufferFormat;
use nvenc::sys::enums::NVencParamsRcMode;
use nvenc::sys::enums::NVencPicStruct;
use nvenc::sys::enums::NVencPicType;
use nvenc::sys::structs::NVencRcParams;
use std::io;
use std::io::Cursor;
use windows::Win32::Foundation::HMODULE;
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
use windows::Win32::Graphics::Direct3D11::D3D11_BIND_RENDER_TARGET;
use windows::Win32::Graphics::Direct3D11::D3D11_BIND_SHADER_RESOURCE;
use windows::Win32::Graphics::Direct3D11::D3D11_CREATE_DEVICE_BGRA_SUPPORT;
use windows::Win32::Graphics::Direct3D11::D3D11_SDK_VERSION;
use windows::Win32::Graphics::Direct3D11::D3D11_TEXTURE2D_DESC;
use windows::Win32::Graphics::Direct3D11::D3D11_USAGE_DEFAULT;
use windows::Win32::Graphics::Direct3D11::D3D11CreateDevice;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC;
use windows::Win32::Graphics::Dxgi::IDXGIAdapter;
use windows_capture::dxgi_duplication_api::DxgiDuplicationApi;
use windows_capture::dxgi_duplication_api::DxgiDuplicationFormat;

#[test]
fn vbv_holds_two_frame_budgets() {
    assert_eq!(vbv_buffer_bits(8_000_000, 30), 533_332);
    assert_eq!(vbv_buffer_bits(80_000_000, 120), 1_333_332);
    assert_eq!(vbv_buffer_bits(1_000_000, 0), 2_000_000);
}

#[test]
fn rate_control_writes_cbr_and_vbv_slots() {
    // SAFETY: every NV_ENC_RC_PARAMS field is an integer, an integer array
    // or a C enum with a zero variant, so all-zero bytes are a valid value.
    let mut rc: NVencRcParams = unsafe { std::mem::MaybeUninit::zeroed().assume_init() };
    configure_rate_control(&mut rc, 6_800_000, 30, false);
    let fields = std::ptr::from_ref(&rc).cast::<u32>();
    // SAFETY: the struct is at least ten u32 slots long (see the const asserts).
    let slots: Vec<u32> = (0..=RC_BIT_FIELDS_INDEX)
        .map(|index| unsafe { fields.add(index).read() })
        .collect();
    assert_eq!(slots[1], NVencParamsRcMode::CBR as u32);
    assert_eq!(slots[RC_AVERAGE_BIT_RATE_INDEX], 6_800_000);
    assert_eq!(slots[6], 0, "maxBitRate stays unset for CBR");
    assert_eq!(slots[RC_VBV_BUFFER_SIZE_INDEX], 453_332);
    assert_eq!(slots[RC_VBV_INITIAL_DELAY_INDEX], 453_332);
    assert_eq!(rc.look_ahead_depth, 0);
    assert_eq!(slots[RC_BIT_FIELDS_INDEX] & RC_ENABLE_LOOKAHEAD_BIT, 0);
    assert_ne!(slots[RC_BIT_FIELDS_INDEX] & RC_ZERO_REORDER_DELAY_BIT, 0);
}

#[test]
fn quality_rate_control_uses_vbr_headroom() {
    // SAFETY: every NV_ENC_RC_PARAMS field is an integer, an integer array
    // or a C enum with a zero variant, so all-zero bytes are a valid value.
    let mut rc: NVencRcParams = unsafe { std::mem::MaybeUninit::zeroed().assume_init() };
    configure_rate_control(&mut rc, 8_000_000, 60, true);
    let fields = std::ptr::from_ref(&rc).cast::<u32>();
    // SAFETY: the struct spans at least ten u32 slots (see the const asserts).
    let slots: Vec<u32> = (0..=RC_BIT_FIELDS_INDEX)
        .map(|index| unsafe { fields.add(index).read() })
        .collect();
    assert_eq!(slots[1], NVencParamsRcMode::VBR as u32);
    assert_eq!(slots[RC_AVERAGE_BIT_RATE_INDEX], 8_000_000);
    assert_eq!(slots[RC_MAX_BIT_RATE_INDEX], 12_000_000);
    assert_eq!(
        slots[RC_VBV_BUFFER_SIZE_INDEX],
        vbv_buffer_bits(8_000_000, 60) * 3
    );
    assert_eq!(rc.look_ahead_depth, 0);
    assert_eq!(slots[RC_BIT_FIELDS_INDEX] & RC_ENABLE_LOOKAHEAD_BIT, 0);
    assert_ne!(slots[RC_BIT_FIELDS_INDEX] & RC_ZERO_REORDER_DELAY_BIT, 0);
}

#[test]
fn quality_rate_control_clears_lookahead_and_sets_zero_reorder_delay() {
    // SAFETY: every NV_ENC_RC_PARAMS field is an integer or C enum with a zero variant.
    let mut rc: NVencRcParams = unsafe { std::mem::MaybeUninit::zeroed().assume_init() };
    // Simulate NVIDIA preset P6 / HighQuality defaults
    rc.look_ahead_depth = 16;
    let fields = std::ptr::from_mut(&mut rc).cast::<u32>();
    // SAFETY: `rc` is a valid, uniquely borrowed NV_ENC_RC_PARAMS; RC_BIT_FIELDS_INDEX (slot 9)
    // is within the struct bounds.
    unsafe {
        fields
            .add(RC_BIT_FIELDS_INDEX)
            .write(RC_ENABLE_LOOKAHEAD_BIT);
    }

    configure_rate_control(&mut rc, 50_000_000, 60, true);

    assert_eq!(rc.look_ahead_depth, 0);
    // SAFETY: slot 9 is within `rc` bounds.
    let bitfields = unsafe { fields.add(RC_BIT_FIELDS_INDEX).read() };
    assert_eq!(
        bitfields & RC_ENABLE_LOOKAHEAD_BIT,
        0,
        "lookahead must be disabled"
    );
    assert_ne!(
        bitfields & RC_ZERO_REORDER_DELAY_BIT,
        0,
        "zeroReorderDelay must be set"
    );
}

#[test]
fn need_more_input_is_handled_as_non_fatal_no_packet() {
    assert!(handle_nvenc_picture_result(Ok(())).unwrap());
    assert!(
        !handle_nvenc_picture_result(Err(nvenc::sys::result::NVencError::NeedMoreInput)).unwrap()
    );
    assert!(handle_nvenc_picture_result(Err(nvenc::sys::result::NVencError::Generic)).is_err());
}

#[test]
fn wgc_worker_frame_record_roundtrips() {
    let mut bytes = Vec::new();
    write_frame_record(
        &mut bytes,
        &[1, 2, 3, 4],
        true,
        42,
        100,
        250,
        FrameStages {
            capture_us: 700,
            encode_us: 3_100,
        },
    )
    .unwrap();
    assert_eq!(bytes.len(), WGC_RECORD_HEADER + 4);
    let mut cursor = Cursor::new(bytes);
    let mut buffer = Vec::new();
    let record = read_frame_record(&mut cursor, &mut buffer)
        .unwrap()
        .expect("frame record");
    assert!(record.keyframe);
    assert_eq!(record.pts_us, 42);
    assert_eq!(record.capture_host_us, 100);
    assert_eq!(record.send_host_us, 250);
    assert_eq!(record.stages.capture_us, 700);
    assert_eq!(record.stages.encode_us, 3_100);
    assert_eq!(record.data, [1, 2, 3, 4]);
    assert!(
        read_frame_record(&mut cursor, &mut buffer)
            .unwrap()
            .is_none()
    );
}

#[test]
fn wgc_worker_rejects_bad_magic_and_truncated_records() {
    let mut bytes = Vec::new();
    write_frame_record(&mut bytes, &[9], false, 1, 2, 3, FrameStages::default()).unwrap();
    bytes[0] = b'X';
    let error = read_frame_record(&mut Cursor::new(bytes), &mut Vec::new()).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::InvalidData);

    let mut bytes = Vec::new();
    write_frame_record(&mut bytes, &[9], false, 1, 2, 3, FrameStages::default()).unwrap();
    bytes.truncate(WGC_RECORD_HEADER);
    let error = read_frame_record(&mut Cursor::new(bytes), &mut Vec::new()).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::UnexpectedEof);
}

#[test]
fn host_clock_is_monotonic_and_microsecond_scale() {
    let first = host_monotonic_us();
    thread::sleep(Duration::from_millis(2));
    let second = host_monotonic_us();
    assert!(second > first);
    assert!(second - first >= 1_000);
}

struct NullSink;

impl FrameSink for NullSink {
    fn deliver(&self, _data: &[u8], _keyframe: bool, _pts_us: u64, _c: u64, _s: u64) {}
}

fn test_flags(fps: u32) -> Arc<CaptureFlags> {
    Arc::new(CaptureFlags {
        stop: Arc::new(AtomicBool::new(false)),
        force_keyframe: Arc::new(AtomicBool::new(false)),
        wgc_closed: Arc::new(AtomicBool::new(false)),
        epoch_us: Arc::new(AtomicU64::new(0)),
        sink: Arc::new(NullSink),
        fps,
        bitrate_bps: 1_000_000,
        desired_width: AtomicU32::new(64),
        desired_height: AtomicU32::new(64),
        desired_bitrate_bps: AtomicU32::new(1_000_000),
        desired_fps: AtomicU32::new(fps),
        codec: 0,
        encode_quality: false,
    })
}

#[test]
fn deadline_is_immediate_when_a_pipeline_is_due() {
    let now_us = 10_000_000;
    // Encoded 20 ms ago at 60 fps: the 16.6 ms deadline has passed.
    assert_eq!(
        pipeline_deadline_us(true, Some(now_us - 20_000), None, 16_666, now_us),
        now_us
    );
    // Encoded just now: next wake is the copy deadline, 3/4 of an
    // interval.
    assert_eq!(
        pipeline_deadline_us(true, Some(now_us), Some(now_us), 16_666, now_us),
        now_us + 12_499
    );
    // Copy deadline (3/4 interval) is earlier than the encode deadline
    // when the copy happened more recently than the encode.
    assert_eq!(
        pipeline_deadline_us(true, Some(now_us), Some(now_us - 10_000), 16_666, now_us),
        now_us + 2_499
    );
}

#[test]
fn wait_is_immediate_when_a_pipeline_is_due() {
    let now_us = 10_000_000;
    // Due in the past -> wake on the next 1 ms tick.
    assert_eq!(
        next_pipeline_wait_ms([now_us - 20_000].into_iter(), now_us),
        1
    );
}

#[test]
fn wait_is_capped_at_eight_ms_for_static_desktop() {
    let now_us = 10_000_000;
    // Due in 16.6 ms, capped to 8 ms so a static 120 fps stream is not
    // halved.
    assert_eq!(
        next_pipeline_wait_ms([now_us + 16_666].into_iter(), now_us),
        8
    );
}

#[test]
fn wait_uses_the_earliest_pipeline_deadline() {
    let now_us = 10_000_000;
    assert_eq!(
        next_pipeline_wait_ms([now_us + 16_666, now_us + 3_000].into_iter(), now_us),
        3
    );
}

#[test]
fn empty_pipeline_set_waits_the_full_cap() {
    let now_us = 10_000_000;
    assert_eq!(next_pipeline_wait_ms(std::iter::empty(), now_us), 8);
}

/// PERF-2: compares the old `acquire_next_frame(0)` busy poll with the
/// deadline-based wait on an idle desktop. Prints CPU milliseconds per
/// second for each. Run with:
/// `cargo test -p orchardpane-windows-host dxgi_ -- --ignored --nocapture`
#[test]
#[ignore = "needs an interactive desktop; measures real DXGI idle CPU"]
fn dxgi_deadline_wait_uses_less_idle_cpu_than_polling() {
    use windows::Win32::Foundation::FILETIME;
    use windows::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};

    fn process_cpu_100ns() -> u64 {
        let mut creation = FILETIME::default();
        let mut exit = FILETIME::default();
        let mut kernel = FILETIME::default();
        let mut user = FILETIME::default();
        // SAFETY: `GetCurrentProcess` is a valid pseudo-handle and all four
        // FILETIME out-pointers are valid for the call.
        unsafe {
            GetProcessTimes(
                GetCurrentProcess(),
                &raw mut creation,
                &raw mut exit,
                &raw mut kernel,
                &raw mut user,
            )
        }
        .expect("GetProcessTimes");
        let ticks =
            |time: FILETIME| (u64::from(time.dwHighDateTime) << 32) | u64::from(time.dwLowDateTime);
        ticks(kernel).saturating_add(ticks(user))
    }

    fn measure(dup: &mut DxgiDuplicationApi, timeout_ms: u32, seconds: f64) -> f64 {
        let start = process_cpu_100ns();
        let deadline = Instant::now() + Duration::from_secs_f64(seconds);
        let mut frames = 0u64;
        while Instant::now() < deadline {
            match dup.acquire_next_frame(timeout_ms) {
                Ok(_frame) => frames = frames.saturating_add(1),
                Err(windows_capture::dxgi_duplication_api::Error::Timeout) => {}
                Err(error) => panic!("acquire frame: {error:?}"),
            }
        }
        let elapsed = process_cpu_100ns().saturating_sub(start) as f64 / 10_000.0;
        println!(
            "timeout={timeout_ms}ms frames={frames} cpu_ms_per_s={:.1}",
            elapsed / seconds
        );
        elapsed / seconds
    }

    let monitor = Monitor::primary().expect("primary monitor");
    let mut dup = DxgiDuplicationApi::new_options(monitor, &[DxgiDuplicationFormat::Bgra8])
        .expect("DXGI duplication");
    // Warm up the duplication and the process CPU counters.
    let _ = measure(&mut dup, 0, 0.5);
    let polling = measure(&mut dup, 0, 2.0);
    let deadline = measure(&mut dup, 8, 2.0);
    assert!(
        deadline < polling,
        "deadline wait should use less CPU than polling ({deadline} vs {polling} ms/s)"
    );
}

#[test]
fn uninitialized_or_retrying_pipeline_wakes_immediately() {
    let now_us = 10_000_000;
    let uninitialized = SessionPipeline::new(test_flags(60), Arc::new(AtomicBool::new(false)));
    assert_eq!(uninitialized.next_deadline_us(now_us), now_us);

    let mut retrying = SessionPipeline::new(test_flags(60), Arc::new(AtomicBool::new(false)));
    retrying.retry_after = Some(Instant::now() + Duration::from_millis(500));
    let due = retrying.next_deadline_us(now_us);
    assert!(due > now_us);
}

#[test]
fn wgc_capture_implements_send_without_unsafe_impl() {
    const fn assert_send<T: Send>() {}
    assert_send::<WgcCapture>();
}

/// EXTRA-13 / RUST-12: Exercises WGC capture start and stop from an owning supervisor thread.
#[test]
#[ignore = "needs an active display / GPU for WGC"]
fn wgc_capture_lifecycle_from_owning_thread() {
    let Ok(monitor) = Monitor::primary() else {
        return;
    };
    let flags = test_flags(30);
    let control = match start_wgc(monitor, Arc::clone(&flags)) {
        Ok(c) => c,
        Err(e) => {
            tracing::warn!(%e, "start_wgc not supported in this test environment");
            return;
        }
    };
    std::thread::sleep(Duration::from_millis(200));
    control.stop();
}

#[test]
fn quality_mode_nvenc_session_produces_packets_immediately() {
    let mut device = None;
    // SAFETY: `device` is a valid out-pointer for D3D11CreateDevice.
    unsafe {
        if D3D11CreateDevice(
            None::<&IDXGIAdapter>,
            D3D_DRIVER_TYPE_HARDWARE,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            None,
            D3D11_SDK_VERSION,
            Some(&raw mut device),
            None,
            None,
        )
        .is_err()
        {
            return;
        }
    }
    let Some(device) = device else {
        return;
    };

    for &quality in &[false, true] {
        let session: Session<nvenc::session::NeedsConfig> = match Session::open_dx(&device) {
            Ok(s) => s,
            Err(_) => return,
        };
        let (preset_guid, tuning) = encoder_profile(quality);
        let codec_guid = nvenc_codec_guid(0);
        let Ok((session, mut config)) =
            session.get_encode_preset_config_ex(codec_guid.clone(), preset_guid, tuning)
        else {
            return;
        };

        config.preset_cfg.frame_interval_p = 1;
        config.preset_cfg.gop_len = 120;
        configure_rate_control(&mut config.preset_cfg.rc_params, 50_000_000, 60, quality);

        assert_eq!(config.preset_cfg.rc_params.look_ahead_depth, 0);
        assert_eq!(config.preset_cfg.frame_interval_p, 1);

        let (preset_guid, tuning) = encoder_profile(quality);
        let init = InitParams {
            encode_guid: codec_guid,
            preset_guid,
            resolution: [1920, 1080],
            aspect_ratio: [1920, 1080],
            frame_rate: [60, 1],
            tuning_info: tuning,
            buffer_format: NVencBufferFormat::ABGR,
            encode_config: &mut config.preset_cfg,
            enable_ptd: true,
            max_encoder_resolution: [1920, 1080],
        };
        let encoder = session.init_encoder(init).expect("init_encoder");

        let desc = D3D11_TEXTURE2D_DESC {
            Width: 1920,
            Height: 1080,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: (D3D11_BIND_RENDER_TARGET | D3D11_BIND_SHADER_RESOURCE)
                .0
                .cast_unsigned(),
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        let mut texture = None;
        // SAFETY: `desc` describes a valid 2D texture and `texture` is a valid out-pointer.
        unsafe {
            device
                .CreateTexture2D(&desc, None, Some(&mut texture))
                .expect("CreateTexture2D");
        }
        let texture = texture.expect("texture");
        let registered = encoder
            .register_resource_dx11(&texture, NVencBufferFormat::ABGR, 0)
            .expect("register_resource_dx11");
        let bitstream = encoder
            .create_bitstream_buffer()
            .expect("create_bitstream_buffer");

        let mut total_encode_duration = Duration::ZERO;
        let frame_count = 60;

        for frame_idx in 0..frame_count {
            let start = Instant::now();
            let res = encoder.encode_picture(
                &registered,
                &bitstream,
                frame_idx,
                frame_idx as u64 * 16666,
                NVencBufferFormat::ABGR,
                NVencPicStruct::Frame,
                if frame_idx == 0 {
                    NVencPicType::IDR
                } else {
                    NVencPicType::P
                },
                None,
            );
            let has_packet = handle_nvenc_picture_result(res).expect("handle_nvenc_picture_result");
            assert!(
                has_packet,
                "mode quality={quality} must emit packet immediately on frame {frame_idx}"
            );
            let lock = bitstream.try_lock(true).expect("try_lock");
            assert!(
                !lock.as_slice().is_empty(),
                "encoded bitstream slice must not be empty"
            );
            total_encode_duration += start.elapsed();
        }

        let avg_encode_ms =
            total_encode_duration.as_secs_f64() * 1000.0 / f64::from(frame_count as u32);
        println!(
            "1080p60 mode quality={quality}: avg encode_ms={avg_encode_ms:.3} over {frame_count} frames"
        );
    }
}
