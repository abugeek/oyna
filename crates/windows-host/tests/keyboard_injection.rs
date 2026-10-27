//! End-to-end keyboard injection probe.
//!
//! This test starts the real `orchardpane-win-host` binary, connects to it as an
//! OPV1 client, and sends key packets. It then verifies delivery through two
//! independent Windows mechanisms:
//!
//! 1. A `WH_KEYBOARD_LL` hook records the injected key stream and the
//!    `LLKHF_INJECTED` flag set by `SendInput`.
//! 2. A focused probe window records the resulting `WM_KEYDOWN` / `WM_CHAR`
//!    messages, proving the key reached an application rather than only the
//!    driver input queue.
//!
//! It needs an interactive desktop and a working capture device, so it is
//! ignored by default. Run it explicitly:
//!
//! ```text
//! cargo test -p orchardpane-windows-host --test keyboard_injection -- --ignored --nocapture
//! ```

#![cfg(target_os = "windows")]
#![expect(
    unsafe_code,
    reason = "this module implements the platform FFI boundary"
)]

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::SetFocus;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CS_HREDRAW, CS_VREDRAW, CallNextHookEx, CreateWindowExW, DefWindowProcW, DispatchMessageW,
    GetMessageW, HC_ACTION, KBDLLHOOKSTRUCT, LLKHF_EXTENDED, LLKHF_INJECTED, MSG, PostQuitMessage,
    RegisterClassW, SetForegroundWindow, SetTimer, SetWindowsHookExW, TranslateMessage,
    UnhookWindowsHookEx, WH_KEYBOARD_LL, WM_CHAR, WM_KEYDOWN, WM_SYSKEYDOWN, WM_TIMER, WNDCLASSW,
    WS_OVERLAPPEDWINDOW, WS_VISIBLE,
};

const MAGIC: &[u8; 4] = b"OPV1";
const TYPE_HELLO: u8 = 1;
const TYPE_ACK: u8 = 2;
const TYPE_KEY: u8 = 5;

#[derive(Debug, Clone)]
struct HookEvent {
    vk: u32,
    scan: u32,
    flags: u32,
    injected: bool,
    down: bool,
}

#[derive(Debug, Clone)]
struct WindowEvent {
    message: u32,
    wparam: usize,
}

#[derive(Default, Clone)]
struct Observations {
    hook: Vec<HookEvent>,
    window: Vec<WindowEvent>,
}

static OBSERVATIONS: OnceLock<Arc<Mutex<Observations>>> = OnceLock::new();

fn observations() -> &'static Arc<Mutex<Observations>> {
    OBSERVATIONS.get_or_init(|| Arc::new(Mutex::new(Observations::default())))
}

// SAFETY: Windows invokes this hook with a valid `KBDLLHOOKSTRUCT` in
// `lparam` while the hook is installed; every other result is forwarded.
unsafe extern "system" fn keyboard_hook(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    // SAFETY: Windows invokes this hook with a valid `KBDLLHOOKSTRUCT` in
    // `lparam` while the hook is installed; the pointer is only read here.
    unsafe {
        if code == i32::try_from(HC_ACTION).unwrap_or(0) {
            let info = &*(lparam as *const KBDLLHOOKSTRUCT);
            let down = u32::try_from(wparam).unwrap_or(0) == 0x0100;
            if let Ok(mut observations) = observations().lock() {
                observations.hook.push(HookEvent {
                    vk: info.vkCode,
                    scan: info.scanCode,
                    flags: info.flags,
                    injected: info.flags & LLKHF_INJECTED != 0,
                    down,
                });
            }
        }
        // SAFETY: forwards the same hook arguments Windows passed in.
        CallNextHookEx(std::ptr::null_mut(), code, wparam, lparam)
    }
}

// SAFETY: Windows invokes this window procedure with a live `hwnd` and the
// message arguments that belong to it.
unsafe extern "system" fn window_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match message {
        WM_KEYDOWN | WM_SYSKEYDOWN | WM_CHAR => {
            if let Ok(mut observations) = observations().lock() {
                observations.window.push(WindowEvent { message, wparam });
            }
            // SAFETY: default handling for this live window and message.
            unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
        }
        WM_TIMER => {
            // SAFETY: `PostQuitMessage` has no pointer preconditions.
            unsafe { PostQuitMessage(0) };
            0
        }
        // SAFETY: default handling for this live window and message.
        _ => unsafe { DefWindowProcW(hwnd, message, wparam, lparam) },
    }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

fn create_probe_window() -> Result<HWND, String> {
    // SAFETY: the window class, name and title buffers live until each call
    // returns, and the window procedure matches the registered class.
    unsafe {
        let instance = GetModuleHandleW(std::ptr::null());
        if instance.is_null() {
            return Err("GetModuleHandleW failed".to_string());
        }
        let class_name = wide("OrchardKeyboardProbe");
        let class = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(window_proc),
            hInstance: instance,
            lpszClassName: class_name.as_ptr(),
            ..std::mem::zeroed()
        };
        if RegisterClassW(&raw const class) == 0 {
            return Err("RegisterClassW failed".to_string());
        }
        let title = wide("OrchardPane Keyboard Probe");
        let hwnd = CreateWindowExW(
            0,
            class_name.as_ptr(),
            title.as_ptr(),
            WS_OVERLAPPEDWINDOW | WS_VISIBLE,
            60,
            60,
            520,
            180,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            instance,
            std::ptr::null(),
        );
        if hwnd.is_null() {
            return Err("CreateWindowExW failed".to_string());
        }
        let _ = SetForegroundWindow(hwnd);
        let _ = SetFocus(hwnd);
        Ok(hwnd)
    }
}

fn send_packet(stream: &mut TcpStream, kind: u8, payload: &[u8]) -> std::io::Result<()> {
    let mut packet = Vec::with_capacity(16 + payload.len());
    packet.extend_from_slice(MAGIC);
    packet.push(kind);
    packet.push(0);
    packet.extend_from_slice(&0u16.to_be_bytes());
    packet.extend_from_slice(&0u32.to_be_bytes());
    packet.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    packet.extend_from_slice(payload);
    stream.write_all(&packet)
}

fn read_packet(stream: &mut TcpStream) -> std::io::Result<(u8, Vec<u8>)> {
    let mut header = [0u8; 16];
    stream.read_exact(&mut header)?;
    if &header[0..4] != MAGIC {
        return Err(std::io::Error::other("bad magic"));
    }
    let length = u32::from_be_bytes([header[12], header[13], header[14], header[15]]) as usize;
    let mut payload = vec![0u8; length];
    stream.read_exact(&mut payload)?;
    Ok((header[4], payload))
}

fn hello() -> Vec<u8> {
    let mut payload = Vec::new();
    payload.extend_from_slice(&1u16.to_be_bytes());
    payload.push(2); // HEVC
    payload.push(0); // TCP video
    payload.extend_from_slice(&640u16.to_be_bytes());
    payload.extend_from_slice(&360u16.to_be_bytes());
    payload.extend_from_slice(&30u16.to_be_bytes());
    payload.extend_from_slice(&2_000u32.to_be_bytes());
    payload.push(60);
    payload
}

fn key_packet(down: bool, keysym: u32) -> Vec<u8> {
    let mut payload = Vec::with_capacity(6);
    payload.push(u8::from(down));
    payload.push(0);
    payload.extend_from_slice(&keysym.to_be_bytes());
    payload
}

fn free_port() -> u16 {
    TcpListener::bind(("127.0.0.1", 0))
        .and_then(|listener| listener.local_addr())
        .map_or(5911, |address| address.port())
}

fn wait_for_port(port: u16, timeout: Duration) -> Result<(), String> {
    let start = Instant::now();
    while start.elapsed() < timeout {
        if TcpStream::connect(("127.0.0.1", port)).is_ok() {
            return Ok(());
        }
        thread::sleep(Duration::from_millis(100));
    }
    Err(format!("host did not listen on 127.0.0.1:{port}"))
}

#[test]
#[ignore = "requires an interactive Windows desktop and the real capture host"]
fn keyboard_packets_reach_a_focused_window() -> Result<(), String> {
    let port = free_port();
    let mut host = std::process::Command::new(env!("CARGO_BIN_EXE_orchardpane-win-host"))
        .args([
            "--bind",
            "127.0.0.1",
            "--port",
            &port.to_string(),
            "--fps",
            "30",
            "--bitrate",
            "2000",
        ])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map_err(|error| format!("spawn host: {error}"))?;
    wait_for_port(port, Duration::from_secs(10))?;

    let hwnd = create_probe_window()?;
    thread::sleep(Duration::from_millis(400));

    let stop = Arc::new(AtomicBool::new(false));
    let client_stop = Arc::clone(&stop);
    let client = thread::spawn(move || -> Result<(), String> {
        let mut stream =
            TcpStream::connect(("127.0.0.1", port)).map_err(|error| format!("connect: {error}"))?;
        stream
            .set_read_timeout(Some(Duration::from_secs(10)))
            .map_err(|error| format!("read timeout: {error}"))?;
        send_packet(&mut stream, TYPE_HELLO, &hello())
            .map_err(|error| format!("send hello: {error}"))?;
        loop {
            let (kind, payload) =
                read_packet(&mut stream).map_err(|error| format!("read: {error}"))?;
            if kind == TYPE_ACK {
                if payload.first() != Some(&0) {
                    return Err(format!(
                        "host rejected the stream: status {:?}",
                        payload.first()
                    ));
                }
                break;
            }
        }
        thread::sleep(Duration::from_millis(600));

        // Lowercase `a`, Shift+A while Shift is held, Return, Left arrow, F1,
        // and a keysym that is not in the VK table so it exercises the Unicode
        // fallback.
        for (keysym, down) in [
            (0x0061u32, true),
            (0x0061, false),
            (0xFFE1, true),  // Left Shift down; stays held
            (0x0041, true),  // A
            (0x0041, false), // A up
            (0xFFE1, false), // Left Shift up
            (0xFF0D, true),
            (0xFF0D, false),
            (0xFF51, true),
            (0xFF51, false),
            (0xFFBE, true),
            (0xFFBE, false),
            (0x00E9, true),
            (0x00E9, false),
        ] {
            send_packet(&mut stream, TYPE_KEY, &key_packet(down, keysym))
                .map_err(|error| format!("send key: {error}"))?;
            thread::sleep(Duration::from_millis(80));
        }
        // Leave an extended modifier held and disconnect without releasing it.
        // `release_all` must send a scan-code + extended key-up, not a plain
        // VK 0x11 key-up (RUST-13).
        send_packet(&mut stream, TYPE_KEY, &key_packet(true, 0xFFE4))
            .map_err(|error| format!("send right control: {error}"))?;
        thread::sleep(Duration::from_millis(80));
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline && !client_stop.load(Ordering::Relaxed) {
            thread::sleep(Duration::from_millis(50));
        }
        Ok(())
    });

    // Pump messages while the hook and the probe window are alive.
    // SAFETY: `hwnd` is a live probe window, `message` is a valid MSG, and the
    // hook handle is unhooked exactly once before this block ends.
    unsafe {
        let hook = SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard_hook), std::ptr::null_mut(), 0);
        if hook.is_null() {
            return Err("SetWindowsHookExW failed".to_string());
        }
        let timer = SetTimer(hwnd, 0, 7_000, None);
        if timer == 0 {
            UnhookWindowsHookEx(hook);
            return Err("SetTimer failed".to_string());
        }
        let mut message: MSG = std::mem::zeroed();
        while GetMessageW(&raw mut message, std::ptr::null_mut(), 0, 0) > 0 {
            TranslateMessage(&raw const message);
            DispatchMessageW(&raw const message);
        }
        UnhookWindowsHookEx(hook);
        let _ = hwnd;
    }

    stop.store(true, Ordering::Relaxed);
    client
        .join()
        .map_err(|_| "client thread panicked".to_string())??;
    let _ = host.kill();
    let _ = host.wait();

    let observed = observations()
        .lock()
        .map_err(|_| "observations poisoned".to_string())?
        .clone();
    eprintln!("hook events: {:#?}", observed.hook);
    eprintln!("window events: {:#?}", observed.window);

    let injected_down: Vec<u32> = observed
        .hook
        .iter()
        .filter(|event| event.injected && event.down)
        .map(|event| event.vk)
        .collect();
    for (vk, name) in [
        (0x41u32, "A"),
        (0x0Du32, "Return"),
        (0x25u32, "Left"),
        (0x70u32, "F1"),
        (0xA0u32, "Left Shift"),
    ] {
        assert!(
            injected_down.contains(&vk),
            "Windows did not observe an injected {name} key down (vk {vk:#x}); got {injected_down:?}"
        );
    }

    let right_control_release = observed.hook.iter().find(|event| {
        event.injected
            && !event.down
            && event.vk == 0x11
            && event.scan == 0x1D
            && event.flags & LLKHF_EXTENDED != 0
    });
    assert!(
        right_control_release.is_some(),
        "disconnect did not release Right Control with scan code 0x1D and LLKHF_EXTENDED; hook events: {:#?}",
        observed.hook
    );

    let chars: Vec<char> = observed
        .window
        .iter()
        .filter(|event| event.message == WM_CHAR)
        .filter_map(|event| char::from_u32(u32::try_from(event.wparam).ok()?))
        .collect();
    let keydowns: Vec<u32> = observed
        .window
        .iter()
        .filter(|event| event.message == WM_KEYDOWN || event.message == WM_SYSKEYDOWN)
        .map(|event| u32::try_from(event.wparam).unwrap_or(0))
        .collect();
    eprintln!("focused window chars: {chars:?}");
    eprintln!("focused window keydowns: {keydowns:?}");

    assert!(
        keydowns.contains(&0x41),
        "focused window did not receive WM_KEYDOWN for A; got vk {keydowns:?}"
    );
    assert!(
        chars.contains(&'A'),
        "Shift+A did not produce an uppercase A; the modifier VK/scan state was not applied. chars: {chars:?}"
    );
    assert!(
        keydowns.contains(&0x10),
        "focused window did not receive the generic VK_SHIFT transition; got vk {keydowns:?}"
    );
    assert!(
        chars.contains(&'\r'),
        "focused window did not receive Return; got {chars:?}"
    );
    assert!(
        chars.contains(&'é'),
        "focused window did not receive the Unicode-fallback character; got {chars:?}"
    );

    // The probe window should have received the key too, not just the hook.
    assert!(
        !observed.window.is_empty(),
        "no window messages were observed; the desktop may not have an interactive foreground session"
    );
    Ok(())
}
