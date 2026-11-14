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
        OYNA_HOST_FAILED, OYNA_HOST_RUNNING, OYNA_OK, OYNA_PAIR_ACCEPT_ONCE, OYNA_PAIR_REJECT,
        OYNA_PAIRING_DECLINED, OYNA_PAIRING_PAIRED_ONCE, OYNA_PROMPT_NO, OYNA_PROMPT_ONCE,
        OYNA_PROMPT_PAIRING, OynaHost, OynaHostConfig, OynaHostStatus, OynaIdentity, OynaPairing,
        oyna_host_answer_prompt, oyna_host_free, oyna_host_set_prompt_callbacks, oyna_host_start,
        oyna_host_status, oyna_host_stop, oyna_host_trusted, oyna_identity_free,
        oyna_identity_open, oyna_identity_trusted_count, oyna_pairing_answer, oyna_pairing_free,
        oyna_pairing_start,
    };

    const WAIT_TIMEOUT: Duration = Duration::from_secs(20);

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
}
