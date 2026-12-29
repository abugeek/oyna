//! End-to-end integration test exercising two isolated Windows FFI identities
//! pairing over real loopback TCP/TLS without pre-opening a pairing offer.

#![allow(
    unsafe_code,
    clippy::undocumented_unsafe_blocks,
    clippy::unwrap_used,
    clippy::expect_used
)]

#[cfg(windows)]
mod windows_e2e {
    use std::ffi::{CStr, CString, c_char, c_void};
    use std::mem::MaybeUninit;
    use std::net::TcpListener;
    use std::ptr;
    use std::sync::{Condvar, Mutex};
    use std::time::{Duration, Instant};

    use oyna_win_ffi::{
        OYNA_AUTH_DEVICE, OYNA_CODEC_HEVC, OYNA_CODEC_MASK_ALL, OYNA_ERROR_NOT_CONNECTED,
        OYNA_HOST_FAILED, OYNA_HOST_RUNNING, OYNA_MOUSE_DOWN, OYNA_MOUSE_MOVE, OYNA_MOUSE_UP,
        OYNA_OK, OYNA_PAIR_ACCEPT_ONCE, OYNA_PAIR_REJECT, OYNA_PAIRING_DECLINED,
        OYNA_PAIRING_PAIRED_ONCE, OYNA_PROMPT_NO, OYNA_PROMPT_ONCE, OYNA_PROMPT_PAIRING,
        OYNA_STATE_CLOSED, OYNA_STATE_FAILED, OYNA_STATE_STREAMING, OYNA_TRANSPORT_UDP,
        OynaConnectRequest, OynaHost, OynaHostConfig, OynaHostStatus, OynaIdentity, OynaMetrics,
        OynaPairing, OynaSession, OynaSessionCallbacks, OynaStreamInfo, oyna_host_answer_prompt,
        oyna_host_free, oyna_host_set_prompt_callbacks, oyna_host_start, oyna_host_status,
        oyna_host_stop, oyna_host_trusted, oyna_identity_free, oyna_identity_open,
        oyna_identity_trusted_count, oyna_pairing_answer, oyna_pairing_free, oyna_pairing_start,
        oyna_session_connect, oyna_session_disconnect, oyna_session_free, oyna_session_metrics,
        oyna_session_send_clipboard, oyna_session_send_key, oyna_session_send_pointer,
        oyna_session_state, oyna_win_ffi_init,
    };

    const WAIT_TIMEOUT: Duration = Duration::from_secs(20);
    static TEST_LOCK: Mutex<()> = Mutex::new(());

    /// This test binary cannot be the host's `--wgc-worker` child: libtest
    /// rejects the flag, so every session would wait 5 s for a worker that
    /// never attaches and then fall back to DXGI. Force DXGI from the start so
    /// sessions stream at once and the test does not depend on that wait.
    fn use_dxgi_capture() {
        // SAFETY: called while holding TEST_LOCK and before this test starts a
        // host, so no host thread of this binary reads the variable meanwhile.
        unsafe { std::env::set_var("OYNA_DXGI_CAPTURE", "1") };
    }

    #[derive(Clone, Debug, PartialEq, Eq)]
    struct ComparisonPrompt {
        id: u32,
        peer: String,
        digits: String,
        shapes: [u8; 4],
        colors: [u8; 4],
    }

    #[derive(Default)]
    struct SharedTestState {
        host_prompt: Option<ComparisonPrompt>,
        viewer_prompt: Option<ComparisonPrompt>,
        viewer_result: Option<(i32, Option<String>)>,
    }

    struct SyncHarness {
        state: Mutex<SharedTestState>,
        notify: Condvar,
    }

    impl SyncHarness {
        fn new() -> Self {
            Self {
                state: Mutex::new(SharedTestState::default()),
                notify: Condvar::new(),
            }
        }

        fn reset_round(&self) {
            let mut state = self.state.lock().expect("harness mutex poisoned");
            state.host_prompt = None;
            state.viewer_prompt = None;
            state.viewer_result = None;
        }

        fn wait_for_both_prompts(&self) -> (ComparisonPrompt, ComparisonPrompt) {
            let mut state = self.state.lock().expect("harness mutex poisoned");
            let deadline = Instant::now() + WAIT_TIMEOUT;
            loop {
                if let (Some(host), Some(viewer)) = (&state.host_prompt, &state.viewer_prompt) {
                    return (host.clone(), viewer.clone());
                }
                let remaining = deadline.saturating_duration_since(Instant::now());
                assert!(
                    !remaining.is_zero(),
                    "timed out waiting for comparison prompts (host={:?}, viewer={:?})",
                    state.host_prompt,
                    state.viewer_prompt
                );
                let (next, _) = self
                    .notify
                    .wait_timeout(state, remaining)
                    .expect("harness condvar wait failed");
                state = next;
            }
        }

        fn wait_for_result(&self) -> (i32, Option<String>) {
            let mut state = self.state.lock().expect("harness mutex poisoned");
            let deadline = Instant::now() + WAIT_TIMEOUT;
            loop {
                if let Some(result) = &state.viewer_result {
                    return result.clone();
                }
                let remaining = deadline.saturating_duration_since(Instant::now());
                assert!(
                    !remaining.is_zero(),
                    "timed out waiting for viewer pairing result"
                );
                let (next, _) = self
                    .notify
                    .wait_timeout(state, remaining)
                    .expect("harness condvar wait failed");
                state = next;
            }
        }
    }

    unsafe fn read_cstr(ptr: *const c_char) -> String {
        if ptr.is_null() {
            String::new()
        } else {
            unsafe { CStr::from_ptr(ptr) }
                .to_string_lossy()
                .into_owned()
        }
    }

    unsafe fn read_emblem(shapes: *const u8, colors: *const u8) -> ([u8; 4], [u8; 4]) {
        let mut s = [0u8; 4];
        let mut c = [0u8; 4];
        if !shapes.is_null() {
            unsafe { ptr::copy_nonoverlapping(shapes, s.as_mut_ptr(), 4) };
        }
        if !colors.is_null() {
            unsafe { ptr::copy_nonoverlapping(colors, c.as_mut_ptr(), 4) };
        }
        (s, c)
    }

    unsafe extern "C" fn on_host_prompt(
        user_data: *mut c_void,
        id: u32,
        kind: i32,
        peer: *const c_char,
        digits: *const c_char,
        shapes: *const u8,
        colors: *const u8,
    ) {
        if kind != OYNA_PROMPT_PAIRING || user_data.is_null() {
            return;
        }
        let harness = unsafe { &*user_data.cast::<SyncHarness>() };
        let (s, c) = unsafe { read_emblem(shapes, colors) };
        let prompt = ComparisonPrompt {
            id,
            peer: unsafe { read_cstr(peer) },
            digits: unsafe { read_cstr(digits) },
            shapes: s,
            colors: c,
        };
        let mut state = harness.state.lock().expect("harness mutex poisoned");
        state.host_prompt = Some(prompt);
        harness.notify.notify_all();
    }

    unsafe extern "C" fn on_host_cancel(_user_data: *mut c_void, _id: u32) {}

    unsafe extern "C" fn on_viewer_request(
        user_data: *mut c_void,
        peer_name: *const c_char,
        digits: *const c_char,
        shapes: *const u8,
        colors: *const u8,
    ) {
        let harness = unsafe { &*user_data.cast::<SyncHarness>() };
        let (s, c) = unsafe { read_emblem(shapes, colors) };
        let prompt = ComparisonPrompt {
            id: 0,
            peer: unsafe { read_cstr(peer_name) },
            digits: unsafe { read_cstr(digits) },
            shapes: s,
            colors: c,
        };
        let mut state = harness.state.lock().expect("harness mutex poisoned");
        state.viewer_prompt = Some(prompt);
        harness.notify.notify_all();
    }

    unsafe extern "C" fn on_viewer_result(
        user_data: *mut c_void,
        status: i32,
        detail: *const c_char,
    ) {
        let harness = unsafe { &*user_data.cast::<SyncHarness>() };
        let detail_text = if detail.is_null() {
            None
        } else {
            Some(unsafe { read_cstr(detail) })
        };
        let mut state = harness.state.lock().expect("harness mutex poisoned");
        state.viewer_result = Some((status, detail_text));
        harness.notify.notify_all();
    }

    fn wait_host_running(host: *const OynaHost) {
        let deadline = Instant::now() + WAIT_TIMEOUT;
        loop {
            let mut status: OynaHostStatus = unsafe { MaybeUninit::zeroed().assume_init() };
            assert_eq!(unsafe { oyna_host_status(host, &raw mut status) }, OYNA_OK);
            assert_ne!(status.state, OYNA_HOST_FAILED, "host entered failed state");
            if status.state == OYNA_HOST_RUNNING {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "timed out waiting for host to start (state={})",
                status.state
            );
            std::thread::sleep(Duration::from_millis(25));
        }
    }

    fn trusted_count(identity: *const OynaIdentity) -> u32 {
        let mut count = u32::MAX;
        assert_eq!(
            unsafe { oyna_identity_trusted_count(identity.cast::<c_void>(), &raw mut count) },
            OYNA_OK
        );
        count
    }

    fn reserve_loopback_port() -> u16 {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind ephemeral loopback port");
        listener.local_addr().expect("listener local addr").port()
    }

    #[test]
    fn two_windows_instances_pair_once_and_decline_without_preopened_offer() {
        let _guard = TEST_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        use_dxgi_capture();
        let port = reserve_loopback_port();
        let host_dir = tempfile::tempdir().expect("host temp dir");
        let viewer_dir = tempfile::tempdir().expect("viewer temp dir");

        let host_dir_cstr = CString::new(host_dir.path().to_str().unwrap()).unwrap();
        let viewer_dir_cstr = CString::new(viewer_dir.path().to_str().unwrap()).unwrap();
        let host_name = CString::new("Office Desktop").unwrap();
        let viewer_name = CString::new("Travel Laptop").unwrap();

        let mut host_id: *mut OynaIdentity = ptr::null_mut();
        assert_eq!(
            unsafe {
                oyna_identity_open(host_dir_cstr.as_ptr(), host_name.as_ptr(), &raw mut host_id)
            },
            OYNA_OK
        );
        assert!(!host_id.is_null());

        let mut viewer_id: *mut OynaIdentity = ptr::null_mut();
        assert_eq!(
            unsafe {
                oyna_identity_open(
                    viewer_dir_cstr.as_ptr(),
                    viewer_name.as_ptr(),
                    &raw mut viewer_id,
                )
            },
            OYNA_OK
        );
        assert!(!viewer_id.is_null());

        let harness = Box::new(SyncHarness::new());
        let harness_ptr = ptr::from_ref(&*harness).cast_mut().cast::<c_void>();

        assert_eq!(
            unsafe {
                oyna_host_set_prompt_callbacks(
                    Some(on_host_prompt),
                    Some(on_host_cancel),
                    harness_ptr,
                )
            },
            OYNA_OK
        );

        let config = OynaHostConfig {
            port,
            fps: 30,
            bitrate_kbps: 10_000,
            view_only: 0,
            allow_pairing: 0, // Do NOT pre-open an explicit offer on the host.
            reserved: [0; 2],
            device_dir: host_dir_cstr.as_ptr(),
            instance_name: host_name.as_ptr(),
            match_screen: 2,
            match_confirmed: 0,
            reserved2: [0; 2],
        };
        let mut start_err = 0i32;
        let host = unsafe { oyna_host_start(&raw const config, &raw mut start_err) };
        assert!(!host.is_null(), "oyna_host_start failed with {start_err}");
        wait_host_running(host);

        let target_host = CString::new("127.0.0.1").unwrap();

        // Sub-case A: Ephemeral "Just This Once" pairing without pre-opening "Add a device".
        harness.reset_round();
        let mut pair_err = 0i32;
        let pairing_once: *mut OynaPairing = unsafe {
            oyna_pairing_start(
                viewer_id,
                target_host.as_ptr(),
                port,
                Some(on_viewer_request),
                Some(on_viewer_result),
                harness_ptr,
                &raw mut pair_err,
            )
        };
        assert!(
            !pairing_once.is_null(),
            "oyna_pairing_start (once) failed with {pair_err}"
        );

        let (host_prompt, viewer_prompt) = harness.wait_for_both_prompts();
        assert_eq!(host_prompt.peer, "Travel Laptop");
        assert_eq!(viewer_prompt.peer, "Office Desktop");
        assert_eq!(host_prompt.digits.len(), 6);
        assert_eq!(host_prompt.digits, viewer_prompt.digits);
        assert_eq!(host_prompt.shapes, viewer_prompt.shapes);
        assert_eq!(host_prompt.colors, viewer_prompt.colors);

        assert_eq!(
            unsafe { oyna_pairing_answer(pairing_once, OYNA_PAIR_ACCEPT_ONCE, ptr::null()) },
            OYNA_OK
        );
        assert_eq!(
            oyna_host_answer_prompt(host_prompt.id, OYNA_PROMPT_ONCE),
            OYNA_OK
        );

        let (once_status, once_detail) = harness.wait_for_result();
        assert_eq!(
            once_status, OYNA_PAIRING_PAIRED_ONCE,
            "unexpected one-time pairing status with detail={once_detail:?}"
        );
        unsafe { oyna_pairing_free(pairing_once) };
        assert_eq!(trusted_count(host_id), 0);
        assert_eq!(trusted_count(viewer_id), 0);

        let mut host_trusted_count = 0u32;
        assert_eq!(
            unsafe { oyna_host_trusted(host, &raw mut host_trusted_count) },
            OYNA_OK
        );
        assert_eq!(host_trusted_count, 0);

        // Sub-case B: Declining comparison without pre-opened offer closes cleanly as declined.
        harness.reset_round();
        let pairing_reject: *mut OynaPairing = unsafe {
            oyna_pairing_start(
                viewer_id,
                target_host.as_ptr(),
                port,
                Some(on_viewer_request),
                Some(on_viewer_result),
                harness_ptr,
                &raw mut pair_err,
            )
        };
        assert!(
            !pairing_reject.is_null(),
            "oyna_pairing_start (reject) failed with {pair_err}"
        );

        let (host_prompt, viewer_prompt) = harness.wait_for_both_prompts();
        assert_eq!(host_prompt.peer, "Travel Laptop");
        assert_eq!(viewer_prompt.peer, "Office Desktop");
        assert_eq!(host_prompt.digits, viewer_prompt.digits);
        assert_eq!(host_prompt.shapes, viewer_prompt.shapes);
        assert_eq!(host_prompt.colors, viewer_prompt.colors);

        assert_eq!(
            unsafe { oyna_pairing_answer(pairing_reject, OYNA_PAIR_REJECT, ptr::null()) },
            OYNA_OK
        );
        assert_eq!(
            oyna_host_answer_prompt(host_prompt.id, OYNA_PROMPT_NO),
            OYNA_OK
        );

        let (reject_status, reject_detail) = harness.wait_for_result();
        assert_eq!(
            reject_status, OYNA_PAIRING_DECLINED,
            "unexpected reject pairing status with detail={reject_detail:?}"
        );
        unsafe { oyna_pairing_free(pairing_reject) };
        assert_eq!(trusted_count(host_id), 0);
        assert_eq!(trusted_count(viewer_id), 0);
        assert_eq!(
            unsafe { oyna_host_trusted(host, &raw mut host_trusted_count) },
            OYNA_OK
        );
        assert_eq!(host_trusted_count, 0);

        unsafe {
            oyna_host_stop(host);
            oyna_host_free(host);
            assert_eq!(
                oyna_host_set_prompt_callbacks(None, None, ptr::null_mut()),
                OYNA_OK
            );
            oyna_identity_free(viewer_id);
            oyna_identity_free(host_id);
        }
    }

    #[derive(Default)]
    struct SessionHarnessState {
        state: i32,
        detail: Option<String>,
        info: Option<OynaStreamInfo>,
    }

    struct SessionHarness {
        inner: Mutex<SessionHarnessState>,
        notify: Condvar,
    }

    impl SessionHarness {
        fn new() -> Self {
            Self {
                inner: Mutex::new(SessionHarnessState::default()),
                notify: Condvar::new(),
            }
        }

        fn wait_streaming(&self) -> OynaStreamInfo {
            let mut guard = self.inner.lock().expect("session harness mutex poisoned");
            let deadline = Instant::now() + WAIT_TIMEOUT;
            loop {
                assert_ne!(
                    guard.state, OYNA_STATE_FAILED,
                    "session failed: {:?}",
                    guard.detail
                );
                assert_ne!(
                    guard.state, OYNA_STATE_CLOSED,
                    "session closed before streaming: {:?}",
                    guard.detail
                );
                if guard.state == OYNA_STATE_STREAMING
                    && let Some(info) = guard.info
                {
                    return info;
                }
                let remaining = deadline.saturating_duration_since(Instant::now());
                assert!(
                    !remaining.is_zero(),
                    "timed out waiting for streaming (state={}, info={:?}, detail={:?})",
                    guard.state,
                    guard.info,
                    guard.detail
                );
                let (next, _) = self
                    .notify
                    .wait_timeout(guard, remaining)
                    .expect("session condvar wait failed");
                guard = next;
            }
        }
    }

    unsafe extern "C" fn on_session_state(
        user_data: *mut c_void,
        state: i32,
        detail: *const c_char,
    ) {
        if user_data.is_null() {
            return;
        }
        let harness = unsafe { &*user_data.cast::<SessionHarness>() };
        let detail_text = if detail.is_null() {
            None
        } else {
            Some(unsafe { read_cstr(detail) })
        };
        let mut guard = harness
            .inner
            .lock()
            .expect("session harness mutex poisoned");
        guard.state = state;
        guard.detail = detail_text;
        harness.notify.notify_all();
    }

    unsafe extern "C" fn on_session_info(user_data: *mut c_void, info: *const OynaStreamInfo) {
        if user_data.is_null() || info.is_null() {
            return;
        }
        let harness = unsafe { &*user_data.cast::<SessionHarness>() };
        let mut guard = harness
            .inner
            .lock()
            .expect("session harness mutex poisoned");
        guard.info = Some(unsafe { *info });
        harness.notify.notify_all();
    }

    fn pair_once(
        harness: &SyncHarness,
        viewer_id: *const OynaIdentity,
        target_host: &CStr,
        port: u16,
        expected_viewer_name: &str,
        expected_host_name: &str,
    ) {
        harness.reset_round();
        let harness_ptr = ptr::from_ref(harness).cast_mut().cast::<c_void>();
        let mut pair_err = 0i32;
        let pairing = unsafe {
            oyna_pairing_start(
                viewer_id,
                target_host.as_ptr(),
                port,
                Some(on_viewer_request),
                Some(on_viewer_result),
                harness_ptr,
                &raw mut pair_err,
            )
        };
        assert!(!pairing.is_null(), "oyna_pairing_start failed: {pair_err}");

        let (host_prompt, viewer_prompt) = harness.wait_for_both_prompts();
        assert_eq!(host_prompt.peer, expected_viewer_name);
        assert_eq!(viewer_prompt.peer, expected_host_name);
        assert_eq!(host_prompt.digits, viewer_prompt.digits);
        assert_eq!(host_prompt.shapes, viewer_prompt.shapes);
        assert_eq!(host_prompt.colors, viewer_prompt.colors);

        assert_eq!(
            unsafe { oyna_pairing_answer(pairing, OYNA_PAIR_ACCEPT_ONCE, ptr::null()) },
            OYNA_OK
        );
        assert_eq!(
            oyna_host_answer_prompt(host_prompt.id, OYNA_PROMPT_ONCE),
            OYNA_OK
        );

        let (status, detail) = harness.wait_for_result();
        assert_eq!(
            status, OYNA_PAIRING_PAIRED_ONCE,
            "unexpected pairing status with detail={detail:?}"
        );
        unsafe { oyna_pairing_free(pairing) };
    }

    fn connect_viewer(
        viewer_id: *const OynaIdentity,
        target_host: &CStr,
        port: u16,
    ) -> (*mut OynaSession, Box<SessionHarness>, OynaStreamInfo) {
        let harness = Box::new(SessionHarness::new());
        let harness_ptr = ptr::from_ref(&*harness).cast_mut().cast::<c_void>();
        let request = OynaConnectRequest {
            host: target_host.as_ptr(),
            pairing_code: ptr::null(),
            port,
            width: 1280,
            height: 720,
            fps: 30,
            bitrate_kbps: 8_000,
            auth: OYNA_AUTH_DEVICE,
            quality: 0,
            transport: OYNA_TRANSPORT_UDP,
            codec: OYNA_CODEC_HEVC,
            codec_mask: OYNA_CODEC_MASK_ALL,
        };
        let callbacks = OynaSessionCallbacks {
            on_state: Some(on_session_state),
            on_info: Some(on_session_info),
            on_video: None,
            on_audio: None,
            on_clipboard: None,
            on_notice: None,
            on_mode: None,
            on_rumble: None,
            on_cursor_captured: None,
            on_clipboard_picture: None,
            user_data: harness_ptr,
        };
        let mut connect_err = 0i32;
        let session = unsafe {
            oyna_session_connect(
                &raw const request,
                viewer_id,
                &raw const callbacks,
                &raw mut connect_err,
            )
        };
        assert!(
            !session.is_null(),
            "oyna_session_connect failed with {connect_err}"
        );
        let info = harness.wait_streaming();
        wait_metrics_ready(session);
        (session, harness, info)
    }

    /// `on_state` can report streaming a moment before the connect task stores
    /// the session handle, and until then `oyna_session_metrics` answers
    /// `OYNA_ERROR_NOT_CONNECTED`. Wait for the handle so the checks below
    /// read real metrics.
    fn wait_metrics_ready(session: *const OynaSession) {
        let deadline = Instant::now() + WAIT_TIMEOUT;
        loop {
            let mut metrics: OynaMetrics = unsafe { MaybeUninit::zeroed().assume_init() };
            let status = unsafe { oyna_session_metrics(session, &raw mut metrics) };
            if status == OYNA_OK {
                return;
            }
            assert_eq!(
                status, OYNA_ERROR_NOT_CONNECTED,
                "oyna_session_metrics failed with {status}"
            );
            assert!(
                Instant::now() < deadline,
                "timed out waiting for the session handle"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn read_metrics(session: *const OynaSession) -> OynaMetrics {
        // The stream callback can fire a moment before the connect task
        // stores the session handle, so "not connected yet" right after
        // `wait_streaming` is a race in the test, not a failure.
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let mut metrics: OynaMetrics = unsafe { MaybeUninit::zeroed().assume_init() };
            let code = unsafe { oyna_session_metrics(session, &raw mut metrics) };
            if code == OYNA_ERROR_NOT_CONNECTED && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(20));
                continue;
            }
            assert_eq!(code, OYNA_OK);
            return metrics;
        }
    }

    fn wait_host_viewers(host: *const OynaHost, expected: u32) {
        let deadline = Instant::now() + WAIT_TIMEOUT;
        loop {
            let mut status: OynaHostStatus = unsafe { MaybeUninit::zeroed().assume_init() };
            assert_eq!(unsafe { oyna_host_status(host, &raw mut status) }, OYNA_OK);
            if status.viewers == expected {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "timed out waiting for host viewers={expected} (actual={})",
                status.viewers
            );
            std::thread::sleep(Duration::from_millis(25));
        }
    }

    fn wait_pongs_above(session: *const OynaSession, floor: u64, label: &str) -> OynaMetrics {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let metrics = read_metrics(session);
            if metrics.pongs > floor {
                return metrics;
            }
            assert!(
                Instant::now() < deadline,
                "timed out waiting for {label} pongs > {floor} (pongs={})",
                metrics.pongs
            );
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    #[test]
    fn two_windows_viewers_stream_simultaneously_from_windows_host() {
        let _guard = TEST_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        use_dxgi_capture();
        let log_dir = tempfile::tempdir().expect("log temp dir");
        let log_dir_cstr = CString::new(log_dir.path().to_str().unwrap()).unwrap();
        assert_eq!(unsafe { oyna_win_ffi_init(log_dir_cstr.as_ptr()) }, OYNA_OK);
        let port = reserve_loopback_port();
        let host_dir = tempfile::tempdir().expect("host temp dir");
        let viewer1_dir = tempfile::tempdir().expect("viewer1 temp dir");
        let viewer2_dir = tempfile::tempdir().expect("viewer2 temp dir");

        let host_dir_cstr = CString::new(host_dir.path().to_str().unwrap()).unwrap();
        let viewer1_dir_cstr = CString::new(viewer1_dir.path().to_str().unwrap()).unwrap();
        let viewer2_dir_cstr = CString::new(viewer2_dir.path().to_str().unwrap()).unwrap();
        let host_name = CString::new("Office Desktop").unwrap();
        let viewer1_name = CString::new("Travel Laptop").unwrap();
        let viewer2_name = CString::new("Living Room PC").unwrap();

        let mut host_id: *mut OynaIdentity = ptr::null_mut();
        assert_eq!(
            unsafe {
                oyna_identity_open(host_dir_cstr.as_ptr(), host_name.as_ptr(), &raw mut host_id)
            },
            OYNA_OK
        );
        let mut viewer1_id: *mut OynaIdentity = ptr::null_mut();
        assert_eq!(
            unsafe {
                oyna_identity_open(
                    viewer1_dir_cstr.as_ptr(),
                    viewer1_name.as_ptr(),
                    &raw mut viewer1_id,
                )
            },
            OYNA_OK
        );
        let mut viewer2_id: *mut OynaIdentity = ptr::null_mut();
        assert_eq!(
            unsafe {
                oyna_identity_open(
                    viewer2_dir_cstr.as_ptr(),
                    viewer2_name.as_ptr(),
                    &raw mut viewer2_id,
                )
            },
            OYNA_OK
        );

        let harness = Box::new(SyncHarness::new());
        let harness_ptr = ptr::from_ref(&*harness).cast_mut().cast::<c_void>();
        assert_eq!(
            unsafe {
                oyna_host_set_prompt_callbacks(
                    Some(on_host_prompt),
                    Some(on_host_cancel),
                    harness_ptr,
                )
            },
            OYNA_OK
        );

        let config = OynaHostConfig {
            port,
            fps: 30,
            bitrate_kbps: 8_000,
            view_only: 0,
            allow_pairing: 0,
            reserved: [0; 2],
            device_dir: host_dir_cstr.as_ptr(),
            instance_name: host_name.as_ptr(),
            match_screen: 0,
            match_confirmed: 0,
            reserved2: [0; 2],
        };
        let mut start_err = 0i32;
        let host = unsafe { oyna_host_start(&raw const config, &raw mut start_err) };
        assert!(!host.is_null(), "oyna_host_start failed with {start_err}");
        wait_host_running(host);

        let target_host = CString::new("127.0.0.1").unwrap();

        // Pair both Windows viewer instances ephemerally ("Just This Once") so
        // automated runs never trigger Windows Hello prompts.
        pair_once(
            &harness,
            viewer1_id,
            &target_host,
            port,
            "Travel Laptop",
            "Office Desktop",
        );
        pair_once(
            &harness,
            viewer2_id,
            &target_host,
            port,
            "Living Room PC",
            "Office Desktop",
        );
        assert_eq!(trusted_count(host_id), 0);
        assert_eq!(trusted_count(viewer1_id), 0);
        assert_eq!(trusted_count(viewer2_id), 0);

        // Connect Viewer 1 and verify streaming, pongs, and input/clipboard injection.
        let (session1, _h1, info1) = connect_viewer(viewer1_id, &target_host, port);
        assert!(info1.width > 0 && info1.height > 0);
        assert_eq!(info1.encrypted, 1);
        wait_host_viewers(host, 1);
        let m1_start = wait_pongs_above(session1, 1, "viewer1 initial");

        assert_eq!(
            unsafe { oyna_session_send_pointer(session1, 320, 240, 0, OYNA_MOUSE_MOVE, 0, 0) },
            OYNA_OK
        );
        assert_eq!(
            unsafe { oyna_session_send_pointer(session1, 320, 240, 1, OYNA_MOUSE_DOWN, 0, 0) },
            OYNA_OK
        );
        assert_eq!(
            unsafe { oyna_session_send_pointer(session1, 320, 240, 0, OYNA_MOUSE_UP, 0, 0) },
            OYNA_OK
        );
        assert_eq!(
            unsafe { oyna_session_send_key(session1, 0x0041, 1) },
            OYNA_OK
        );
        assert_eq!(
            unsafe { oyna_session_send_key(session1, 0x0041, 0) },
            OYNA_OK
        );
        let clip = CString::new("oyna-windows-e2e").unwrap();
        assert_eq!(
            unsafe { oyna_session_send_clipboard(session1, clip.as_ptr()) },
            OYNA_OK
        );

        // Connect Viewer 2 simultaneously while Viewer 1 stays active.
        let (session2, _h2, info2) = connect_viewer(viewer2_id, &target_host, port);
        assert!(info2.width > 0 && info2.height > 0);
        assert_eq!(info2.encrypted, 1);
        wait_host_viewers(host, 2);

        // Both Viewer 1 and Viewer 2 must keep receiving pongs simultaneously.
        // Both Viewer 1 and Viewer 2 must keep receiving pongs simultaneously.
        let v1_before = read_metrics(session1).pongs;
        let v2_before = read_metrics(session2).pongs;
        for step in 0..8 {
            std::thread::sleep(Duration::from_secs(1));
            let m1 = read_metrics(session1);
            let m2 = read_metrics(session2);
            eprintln!(
                "t={}s: v1.pongs={}, v2.pongs={}",
                step + 1,
                m1.pongs,
                m2.pongs
            );
            if m1.pongs > v1_before && m2.pongs > v2_before {
                break;
            }
        }
        let v1_after = read_metrics(session1);
        let v2_after = read_metrics(session2);
        eprintln!(
            "PONGS v1: {v1_before} -> {}, v2: {v2_before} -> {}",
            v1_after.pongs, v2_after.pongs
        );
        if (v1_after.pongs <= v1_before || v2_after.pongs <= v2_before)
            && let Ok(log_text) = std::fs::read_to_string(log_dir.path().join("ffi.log"))
        {
            let tail: Vec<_> = log_text
                .lines()
                .filter(|l| !l.contains("mdns_sd::") && !l.contains("receiver report"))
                .collect();
            for line in tail.iter().rev().take(40).rev() {
                eprintln!("LOG: {line}");
            }
        }
        assert!(
            v1_after.pongs > v1_before,
            "viewer1 pongs stalled: before={v1_before} after={}",
            v1_after.pongs
        );
        assert!(
            v2_after.pongs > v2_before,
            "viewer2 pongs stalled: before={v2_before} after={}",
            v2_after.pongs
        );
        assert!(v1_after.pongs > m1_start.pongs);
        assert_eq!(
            unsafe { oyna_session_state(session1) },
            OYNA_STATE_STREAMING
        );
        assert_eq!(
            unsafe { oyna_session_state(session2) },
            OYNA_STATE_STREAMING
        );

        // Disconnect Viewer 2; Viewer 1 stays streaming.
        unsafe {
            oyna_session_disconnect(session2);
            oyna_session_free(session2);
        }
        wait_host_viewers(host, 1);
        assert_eq!(
            unsafe { oyna_session_state(session1) },
            OYNA_STATE_STREAMING
        );

        // Disconnect Viewer 1 and test back-to-back reconnect via fresh one-time pairing.
        unsafe {
            oyna_session_disconnect(session1);
            oyna_session_free(session1);
        }
        wait_host_viewers(host, 0);

        pair_once(
            &harness,
            viewer1_id,
            &target_host,
            port,
            "Travel Laptop",
            "Office Desktop",
        );
        let (session1_reconnected, _h1_reconnected, info1_reconnected) =
            connect_viewer(viewer1_id, &target_host, port);
        assert!(info1_reconnected.width > 0 && info1_reconnected.height > 0);
        wait_host_viewers(host, 1);
        let _ = wait_pongs_above(session1_reconnected, 1, "viewer1 reconnected");

        unsafe {
            oyna_session_disconnect(session1_reconnected);
            oyna_session_free(session1_reconnected);
            oyna_host_stop(host);
            oyna_host_free(host);
            assert_eq!(
                oyna_host_set_prompt_callbacks(None, None, ptr::null_mut()),
                OYNA_OK
            );
            oyna_identity_free(viewer2_id);
            oyna_identity_free(viewer1_id);
            oyna_identity_free(host_id);
        }
    }
}
