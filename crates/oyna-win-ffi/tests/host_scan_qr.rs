//! Tests for the scan-to-pair QR code C ABI export (01-M4).

#![allow(
    unsafe_code,
    clippy::undocumented_unsafe_blocks,
    clippy::borrow_as_ptr,
    clippy::manual_dangling_ptr,
    clippy::naive_bytecount
)]

use oyna_win_ffi::{OYNA_ERROR_INVALID_ARGUMENT, oyna_host_scan_offer_qr};
#[cfg(windows)]
use oyna_win_ffi::{
    OYNA_ERROR_NOT_AVAILABLE, OYNA_OK, OynaHostConfig, oyna_host_allow_pairing,
    oyna_host_close_pairing, oyna_host_free, oyna_host_start, oyna_host_stop,
};
#[cfg(windows)]
use std::ffi::CString;

#[test]
fn scan_offer_qr_validates_pointers() {
    let mut buffer = [0u8; 1024];
    let mut side = 0u32;

    // Null host
    assert_eq!(
        unsafe {
            oyna_host_scan_offer_qr(
                std::ptr::null_mut(),
                buffer.as_mut_ptr(),
                buffer.len(),
                &mut side,
            )
        },
        OYNA_ERROR_INVALID_ARGUMENT
    );

    // Null buffer
    assert_eq!(
        unsafe {
            oyna_host_scan_offer_qr(
                1 as *mut oyna_win_ffi::OynaHostHandle,
                std::ptr::null_mut(),
                buffer.len(),
                &mut side,
            )
        },
        OYNA_ERROR_INVALID_ARGUMENT
    );

    // Null side
    assert_eq!(
        unsafe {
            oyna_host_scan_offer_qr(
                1 as *mut oyna_win_ffi::OynaHostHandle,
                buffer.as_mut_ptr(),
                buffer.len(),
                std::ptr::null_mut(),
            )
        },
        OYNA_ERROR_INVALID_ARGUMENT
    );
}

#[cfg(windows)]
#[test]
fn scan_offer_qr_lifecycle() {
    let temp_dir = tempfile::tempdir().expect("temp dir");
    let dir_cstr = CString::new(temp_dir.path().to_str().unwrap()).unwrap();
    let name_cstr = CString::new("TestPC").unwrap();

    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind ephemeral port");
    let port = listener.local_addr().unwrap().port();
    drop(listener);

    let config = OynaHostConfig {
        port,
        fps: 30,
        bitrate_kbps: 10_000,
        view_only: 0,
        allow_pairing: 0,
        reserved: [0; 2],
        device_dir: dir_cstr.as_ptr(),
        instance_name: name_cstr.as_ptr(),
        match_screen: 2,
        match_confirmed: 0,
        reserved2: [0; 2],
    };

    let mut error = 0;
    let host = unsafe { oyna_host_start(&config, &mut error) };
    assert!(!host.is_null(), "host start failed with {error}");

    let mut buffer = vec![0u8; 4096];
    let mut side = 0u32;

    // Initially allow_pairing was 0, so no offer is open
    let res = unsafe {
        oyna_host_scan_offer_qr(host.cast(), buffer.as_mut_ptr(), buffer.len(), &mut side)
    };
    assert_eq!(res, OYNA_ERROR_NOT_AVAILABLE);

    // Now open pairing offer
    assert_eq!(unsafe { oyna_host_allow_pairing(host) }, OYNA_OK);

    // Calling with capacity too small gives OYNA_ERROR_INVALID_ARGUMENT, but populates side
    let mut small_buf = [0u8; 4];
    let res_small = unsafe {
        oyna_host_scan_offer_qr(
            host.cast(),
            small_buf.as_mut_ptr(),
            small_buf.len(),
            &mut side,
        )
    };
    assert_eq!(res_small, OYNA_ERROR_INVALID_ARGUMENT);
    assert!(
        side >= 21,
        "QR side width should be at least 21 (v1), got {side}"
    );

    // Calling with adequate buffer succeeds
    let res_ok = unsafe {
        oyna_host_scan_offer_qr(host.cast(), buffer.as_mut_ptr(), buffer.len(), &mut side)
    };
    assert_eq!(res_ok, OYNA_OK);
    assert!(side >= 21);

    let module_count = (side * side) as usize;
    let modules = &buffer[..module_count];

    // Every module must be either 0 (white) or 1 (black)
    assert!(modules.iter().all(|&m| m == 0 || m == 1));

    // A real QR code has both white and black modules
    let black_count = modules.iter().filter(|&&m| m == 1).count();
    let white_count = modules.iter().filter(|&&m| m == 0).count();
    assert!(black_count > 0, "QR must have dark modules");
    assert!(white_count > 0, "QR must have light modules");

    // Close pairing
    assert_eq!(unsafe { oyna_host_close_pairing(host) }, OYNA_OK);

    // After closing pairing, scan offer is closed
    let res_closed = unsafe {
        oyna_host_scan_offer_qr(host.cast(), buffer.as_mut_ptr(), buffer.len(), &mut side)
    };
    assert_eq!(res_closed, OYNA_ERROR_NOT_AVAILABLE);

    unsafe {
        oyna_host_stop(host);
        oyna_host_free(host);
    }
}
