// Windows native video presenter for Oyna.
//
// An owned popup HWND is placed over the shell's client area (the Tauri
// WebView2 child, or the WinUI session window) and renders decoded video
// through a DXGI flip-model swapchain. The overlay takes pointer and keyboard
// input itself and reports it through the process-wide callbacks below; the
// shell never maps a key. Release builds exclude the surface from screen
// capture, which is why automation screenshots show it black.
//
// Decode uses the Media Foundation decoder MFT (H.264 ES or HEVC ES Annex B
// with start codes, or AV1 OBUs) with a DXGI device manager. Output NV12
// textures are converted to BGRA by ID3D11VideoProcessor and presented on the
// swapchain.

#define NOMINMAX
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <windowsx.h>
#include <d3d11.h>
#include <d3d10.h>
#include <dxgi1_2.h>
#include <dxgi1_3.h>
// DXGI_FEATURE_PRESENT_ALLOW_TEARING and IDXGIFactory5, for the tearing probe
// (plan 08 M3).
#include <dxgi1_5.h>
#include <mfapi.h>
#include <mferror.h>
#include <mfidl.h>
#include <mftransform.h>
// ICodecAPI (the interface behind CODECAPI_AVLowLatencyMode) is declared in
// strmif.h, not codecapi.h, which only carries the property GUIDs.
#include <strmif.h>
#include <codecapi.h>
#include <wrl/client.h>

#include <algorithm>
#include <cmath>
#include <atomic>
#include <chrono>
#include <condition_variable>
#include <cstdarg>
#include <cstdint>
#include <cstdio>
#include <cstring>
#include <cstdlib>
#include "DecoderQueue.h"
#include <fstream>
#include <mutex>
#include <string>
#include <thread>
#include <unordered_map>
#include <vector>

using Microsoft::WRL::ComPtr;

namespace {

void (*g_log_fn)(const char *) = nullptr;

void Log(const char *format, ...) {
    if (g_log_fn == nullptr) {
        return;
    }
    char buffer[1024];
    va_list args;
    va_start(args, format);
    vsnprintf(buffer, sizeof(buffer), format, args);
    va_end(args);
    g_log_fn(buffer);
}

#define CHECK_HR(expr)                                                                  \
    do {                                                                                \
        HRESULT check_hr_ = (expr);                                                     \
        if (FAILED(check_hr_)) {                                                        \
            Log("%s failed: 0x%08lx", #expr, static_cast<unsigned long>(check_hr_));    \
            return false;                                                               \
        }                                                                               \
    } while (0)

const char *CodecName(int codec) {
    switch (codec) {
        case 1:
            return "H.264";
        case 2:
            return "HEVC";
        case 3:
            return "AV1";
        default:
            return "unknown";
    }
}

// FCC('AV01'). Declared here instead of relying on MFVideoFormat_AV1, which
// mfapi.h only exposes when WDK_NTDDI_VERSION is set by a driver build.
const GUID kAv1Subtype = {
    0x31305641,
    0x0000,
    0x0010,
    {0x80, 0x00, 0x00, 0xAA, 0x00, 0x38, 0x9B, 0x71},
};

GUID CodecSubtype(int codec) {
    switch (codec) {
        case 1:
            return MFVideoFormat_H264_ES;
        case 2:
            return MFVideoFormat_HEVC_ES;
        default:
            return kAv1Subtype;
    }
}

using oyna::Frame;

// How far behind the newest received frame the last presented frame is, in
// milliseconds. This is the part of the glass-to-glass delay that belongs to
// the decoder and the present loop.
std::atomic<uint64_t> g_newest_pts_us{0};
std::atomic<uint64_t> g_presented_pts_us{0};
std::atomic<uint64_t> g_delay_sum_us{0};
std::atomic<uint64_t> g_delay_samples{0};
std::atomic<uint64_t> g_delay_max_us{0};

enum class SurfaceMode { Popup, Composition };

struct Handle {
    HWND parent = nullptr;
    HWND child = nullptr;
    /// Popup owns an HWND and receives input; Composition hands its swap chain
    /// to a WinUI SwapChainPanel and takes input from C# instead.
    SurfaceMode mode = SurfaceMode::Popup;
    /// Parent window excluded from screen capture in release builds.
    HWND capture_window = nullptr;
    /// Requested swap-chain size for Composition, in physical pixels.
    std::atomic<int> requested_width{0};
    std::atomic<int> requested_height{0};
    /// Signaled when the composition swap chain can take another frame.
    HANDLE frame_waitable = nullptr;
    /// Set when create_composition made the device before starting the thread.
    bool device_ready = false;
    int codec = 2;
    int stream_width = 0;
    int stream_height = 0;
    int fps = 120;

    std::atomic<uint64_t> frames{0};
    std::atomic<uint64_t> decoded{0};
    std::atomic<uint64_t> presented{0};
    // Same clock as Stopwatch.GetTimestamp in the WinUI process.
    std::atomic<int64_t> first_decoded_qpc{0};
    std::atomic<int64_t> first_present_qpc{0};
    std::atomic<uint64_t> skipped{0};
    std::atomic<uint64_t> failures{0};
    std::atomic<int> status{0};
    std::atomic<int> needs_keyframe{0};
    /// Last time a frame reached the screen, and the last time this watchdog
    /// asked for an IDR (both in GetTickCount64 milliseconds).
    std::atomic<uint64_t> last_present_tick{0};
    std::atomic<uint64_t> last_stall_request{0};
    std::atomic<bool> stop{false};
    /// The shell asked for tearing presents (plan 08 M3). The swap chain flag
    /// is fixed at creation, so a change sets `swapchain_dirty` and the render
    /// thread rebuilds it — one thread owns the swap chain, always.
    std::atomic<bool> tearing{false};
    /// Whether the live swap chain actually carries the tearing flag. False
    /// when the adapter or the OS refuses it, so the shell can say so instead
    /// of claiming a feature that is not running.
    std::atomic<bool> tearing_active{false};
    std::atomic<bool> swapchain_dirty{false};

    std::mutex mutex;
    std::condition_variable condition;
    oyna::DecoderQueue queue;

    std::thread thread;

    ComPtr<ID3D11Device> device;
    ComPtr<ID3D11DeviceContext> context;
    ComPtr<IDXGISwapChain1> swapchain;
    ComPtr<ID3D11VideoDevice> video_device;
    ComPtr<ID3D11VideoContext> video_context;
    ComPtr<ID3D11VideoProcessorEnumerator> processor_enum;
    ComPtr<ID3D11VideoProcessor> processor;
    ComPtr<IMFDXGIDeviceManager> device_manager;
    ComPtr<IMFTransform> decoder;
    UINT reset_token = 0;
    int swap_width = 0;
    int swap_height = 0;
    int processor_width = 0;
    int processor_height = 0;
    int offset_x = 0;
    int offset_y = 0;
    HWND webview = nullptr;
    std::unordered_map<UINT, WCHAR> key_chars;
    bool relative_mode = false;
    bool cursor_hidden = false;
    POINT relative_last = {0, 0};
    std::atomic<uint64_t> last_presented_pts{0};
    // OCR uses an in-memory one-shot readback, separate from diagnostic dumps.
    std::atomic<bool> picture_requested{false};
    std::mutex picture_mutex;
    std::vector<uint8_t> picture;
    bool dump_requested = false;
    /// `OYNA_NATIVE_WIN_DUMP=series`: dump every second presented frame after
    /// the sentinel file appears, while the sharpness harness runs.
    bool dump_series = false;
    bool dumping = false;
    int dump_written = 0;
    /// Tick of the last dump, so the first frame after an idle gap (the still
    /// refinement the harness must see) is never skipped by the sampling.
    uint64_t dump_last_tick = 0;
    bool dumped = false;
    ComPtr<ID3D11Texture2D> dump_staging;
    int dump_width = 0;
    int dump_height = 0;
    bool media_foundation_started = false;

    // Plan 12 R1 prototype. When enabled (`OYNA_REPROJECT=1`), every presented
    // frame is copied to `last_frame`; a wheel event shifts that copy
    // immediately, and the next real frame replaces it. `pending_scroll` is
    // wheel units (120 per notch) waiting for the render thread, and
    // `reproject_offset` is the shift currently on screen, reset by a real
    // frame. `reproject_gain` is pixels per notch; the default matches the
    // host's pixel-unit scroll, so one notch predicts 120 px.
    /// True while the last frame did not fill the surface (the surface aspect
    /// differs from the stream's); the bars stay black and the shift prototype
    /// stays off, because it copies the frame one-to-one.
    bool letterboxed = false;
    bool reproject_enabled = false;
    int reproject_gain = 120;
    std::atomic<int> pending_scroll{0};
    std::atomic<uint64_t> reprojected{0};
    int reproject_offset = 0;
    ComPtr<ID3D11Texture2D> last_frame;
    int last_frame_width = 0;
    int last_frame_height = 0;
};

std::once_flag g_class_once;
constexpr wchar_t kClassName[] = L"OynaNativeVideoSurface";
constexpr UINT kRelativeMessage = WM_APP + 1;
constexpr LPARAM kInjectedExtraInfo = 0x4F524348;

// The owning surface is the first argument so a shell with several session
// windows can route input to the right session.
void (*g_input_fn)(void *owner, int kind, int x, int y, int buttons, int wheel) = nullptr;
void (*g_key_fn)(void *owner, int down, unsigned int keysym) = nullptr;
void (*g_relative_release_fn)(void *owner) = nullptr;
void (*g_present_fn)(uint64_t pts_us) = nullptr;

unsigned int SpecialKeysym(UINT vk) {
    switch (vk) {
    case VK_RETURN: return 0xFF0D;
    case VK_TAB: return 0xFF09;
    case VK_BACK: return 0xFF08;
    case VK_ESCAPE: return 0xFF1B;
    case VK_DELETE: return 0xFFFF;
    case VK_INSERT: return 0xFF63;
    case VK_HOME: return 0xFF50;
    case VK_END: return 0xFF57;
    case VK_PRIOR: return 0xFF55;
    case VK_NEXT: return 0xFF56;
    case VK_LEFT: return 0xFF51;
    case VK_UP: return 0xFF52;
    case VK_RIGHT: return 0xFF53;
    case VK_DOWN: return 0xFF54;
    case VK_F1: return 0xFFBE;
    case VK_F2: return 0xFFBF;
    case VK_F3: return 0xFFC0;
    case VK_F4: return 0xFFC1;
    case VK_F5: return 0xFFC2;
    case VK_F6: return 0xFFC3;
    case VK_F7: return 0xFFC4;
    case VK_F8: return 0xFFC5;
    case VK_F9: return 0xFFC6;
    case VK_F10: return 0xFFC7;
    case VK_F11: return 0xFFC8;
    case VK_F12: return 0xFFC9;
    case VK_SHIFT: return 0xFFE1;
    case VK_CONTROL: return 0xFFE3;
    case VK_MENU: return 0xFFE9;
    case VK_LWIN: return 0xFFE7;
    case VK_RWIN: return 0xFFE8;
    case VK_CAPITAL: return 0xFFE5;
    default: return 0;
    }
}

unsigned int KeysymForEvent(UINT vk, UINT scan) {
    const unsigned int special = SpecialKeysym(vk);
    if (special != 0) {
        return special;
    }
    BYTE state[256] = {};
    GetKeyboardState(state);
    // With Ctrl held, ToUnicode turns C into the control character 0x03, which
    // no host can map back to a key, so Ctrl+C (and Command+C on a Mac) never
    // reached it. Read the character without Ctrl, unless Alt is down too:
    // Ctrl+Alt is AltGr on many layouts and types characters such as @.
    if ((state[VK_MENU] & 0x80) == 0) {
        state[VK_CONTROL] = 0;
        state[VK_LCONTROL] = 0;
        state[VK_RCONTROL] = 0;
    }
    WCHAR buffer[4] = {};
    const int count = ToUnicode(vk, scan, state, buffer, 4, 0);
    if (count > 0) {
        return static_cast<unsigned int>(buffer[0]);
    }
    return 0;
}

void CenterCursor(HWND hwnd, POINT *center) {
    RECT client = {};
    GetClientRect(hwnd, &client);
    POINT point = {(client.left + client.right) / 2, (client.top + client.bottom) / 2};
    ClientToScreen(hwnd, &point);
    SetCursorPos(point.x, point.y);
    // Read back the actual position: SetCursorPos can round by one pixel on
    // mixed-DPI setups, and using the requested point would leak that error as
    // a tiny relative delta after every recenter.
    POINT actual = point;
    GetCursorPos(&actual);
    *center = actual;
}

void SetRelativeMode(Handle *handle, bool enabled) {
    if (handle == nullptr || handle->child == nullptr || handle->relative_mode == enabled) {
        return;
    }
    handle->relative_mode = enabled;
    if (enabled) {
        SetForegroundWindow(handle->child);
        SetFocus(handle->child);
        SetCapture(handle->child);
        CenterCursor(handle->child, &handle->relative_last);
        if (!handle->cursor_hidden) {
            ShowCursor(FALSE);
            handle->cursor_hidden = true;
        }
        SetCursor(nullptr);
        Log("relative mouse enabled");
    } else {
        if (GetCapture() == handle->child) {
            ReleaseCapture();
        }
        if (handle->cursor_hidden) {
            ShowCursor(TRUE);
            handle->cursor_hidden = false;
        }
        SetCursor(LoadCursorW(nullptr, reinterpret_cast<LPCWSTR>(IDC_ARROW)));
        handle->relative_last = {0, 0};
        Log("relative mouse disabled");
    }
}

void ReleaseRelative(Handle *handle) {
    if (handle == nullptr || !handle->relative_mode) {
        return;
    }
    SetRelativeMode(handle, false);
    if (g_relative_release_fn != nullptr) {
        g_relative_release_fn(handle);
    }
}

LRESULT CALLBACK SurfaceWindowProc(HWND hwnd, UINT message, WPARAM wparam, LPARAM lparam) {
    auto *handle = reinterpret_cast<Handle *>(GetWindowLongPtrW(hwnd, GWLP_USERDATA));
    if (!InSendMessage() && GetMessageExtraInfo() == kInjectedExtraInfo &&
        ((message >= WM_MOUSEFIRST && message <= WM_MOUSELAST) ||
         (message >= WM_KEYFIRST && message <= WM_KEYLAST))) {
        // Ignore input synthesized by our own host. On a loopback connection
        // this prevents injected events from being read back as new input.
        return 0;
    }
    switch (message) {
    case WM_ERASEBKGND:
        return 1;
    case WM_MOUSEACTIVATE:
        return MA_ACTIVATE;
    case kRelativeMessage:
        SetRelativeMode(handle, wparam != 0);
        return 0;
    case WM_SETCURSOR:
        if (handle != nullptr && handle->relative_mode) {
            SetCursor(nullptr);
            return TRUE;
        }
        break;
    case WM_KILLFOCUS:
    case WM_CAPTURECHANGED:
        ReleaseRelative(handle);
        return 0;
    case WM_KEYDOWN:
    case WM_SYSKEYDOWN:
    case WM_KEYUP:
    case WM_SYSKEYUP:
        if (handle != nullptr && handle->relative_mode && wparam == VK_ESCAPE &&
            (message == WM_KEYDOWN || message == WM_SYSKEYDOWN)) {
            // Release capture but still forward Esc so the host/game sees it.
            ReleaseRelative(handle);
        }
        if (handle != nullptr && g_key_fn != nullptr) {
            const auto vk = static_cast<UINT>(wparam);
            const auto scan = static_cast<UINT>((lparam >> 16) & 0xff);
            unsigned int keysym = 0;
            if (message == WM_KEYDOWN || message == WM_SYSKEYDOWN) {
                keysym = KeysymForEvent(vk, scan);
                if (keysym != 0) {
                    handle->key_chars[vk] = static_cast<WCHAR>(keysym);
                }
            } else {
                const auto found = handle->key_chars.find(vk);
                if (found != handle->key_chars.end()) {
                    keysym = found->second;
                    handle->key_chars.erase(found);
                } else {
                    keysym = KeysymForEvent(vk, scan);
                }
            }
            if (keysym != 0) {
                g_key_fn(handle,
                         (message == WM_KEYDOWN || message == WM_SYSKEYDOWN) ? 1 : 0,
                         keysym);
            }
        }
        return 0;
    case WM_CHAR:
        return 0;
    case WM_MOUSEMOVE:
    case WM_LBUTTONDOWN:
    case WM_LBUTTONUP:
    case WM_RBUTTONDOWN:
    case WM_RBUTTONUP:
    case WM_MBUTTONDOWN:
    case WM_MBUTTONUP:
    case WM_MOUSEWHEEL:
        if (handle != nullptr && g_input_fn != nullptr) {
            int buttons = 0;
            if (wparam & MK_LBUTTON) {
                buttons |= 1;
            }
            if (wparam & MK_RBUTTON) {
                buttons |= 2;
            }
            if (wparam & MK_MBUTTON) {
                buttons |= 4;
            }
            const int wheel = message == WM_MOUSEWHEEL ? GET_WHEEL_DELTA_WPARAM(wparam) : 0;
            if (handle->relative_mode) {
                if (message == WM_MOUSEMOVE) {
                    POINT screen = {GET_X_LPARAM(lparam), GET_Y_LPARAM(lparam)};
                    ClientToScreen(hwnd, &screen);
                    int delta_x = screen.x - handle->relative_last.x;
                    int delta_y = screen.y - handle->relative_last.y;
                    POINT center = {0, 0};
                    CenterCursor(hwnd, &center);
                    handle->relative_last = center;
                    if (delta_x != 0 || delta_y != 0) {
                        delta_x = std::clamp(delta_x, -32767, 32767);
                        delta_y = std::clamp(delta_y, -32767, 32767);
                        g_input_fn(handle, 4, delta_x, delta_y, buttons, 0);
                    }
                } else {
                    g_input_fn(handle, 4, 0, 0, buttons, wheel);
                }
                return 0;
            }
            if (message == WM_LBUTTONDOWN || message == WM_RBUTTONDOWN ||
                message == WM_MBUTTONDOWN) {
                SetForegroundWindow(hwnd);
                SetFocus(hwnd);
            }
            POINT point = {GET_X_LPARAM(lparam), GET_Y_LPARAM(lparam)};
            if (message == WM_MOUSEWHEEL) {
                ScreenToClient(hwnd, &point);
            }
            int action = 0;
            switch (message) {
            case WM_LBUTTONDOWN:
            case WM_RBUTTONDOWN:
            case WM_MBUTTONDOWN:
                action = 1;
                break;
            case WM_LBUTTONUP:
            case WM_RBUTTONUP:
            case WM_MBUTTONUP:
                action = 2;
                break;
            case WM_MOUSEWHEEL:
                action = 3;
                break;
            default:
                action = 0;
                break;
            }
            int framebuffer_x = point.x;
            int framebuffer_y = point.y;
            RECT client = {};
            GetClientRect(hwnd, &client);
            const int client_width = std::max(1L, client.right - client.left);
            const int client_height = std::max(1L, client.bottom - client.top);
            int stream_width, stream_height;
            {
                std::lock_guard<std::mutex> lock(handle->mutex);
                stream_width = handle->stream_width;
                stream_height = handle->stream_height;
            }
            if (stream_width > 0 && stream_height > 0) {
                const double scale = std::min(
                    static_cast<double>(client_width) / stream_width,
                    static_cast<double>(client_height) / stream_height);
                if (scale > 0.0) {
                    const int content_width =
                        static_cast<int>(std::lround(stream_width * scale));
                    const int content_height =
                        static_cast<int>(std::lround(stream_height * scale));
                    const int offset_x = (client_width - content_width) / 2;
                    const int offset_y = (client_height - content_height) / 2;
                    framebuffer_x = static_cast<int>(
                        std::lround((point.x - offset_x) / scale));
                    framebuffer_y = static_cast<int>(
                        std::lround((point.y - offset_y) / scale));
                    framebuffer_x = std::clamp(framebuffer_x, 0, stream_width - 1);
                    framebuffer_y = std::clamp(framebuffer_y, 0, stream_height - 1);
                }
            }
            g_input_fn(handle, action, framebuffer_x, framebuffer_y, buttons, wheel);
        }
        return 0;
    default:
        return DefWindowProcW(hwnd, message, wparam, lparam);
    }
}
void EnsureWindowClass() {
    std::call_once(g_class_once, [] {
        WNDCLASSEXW window_class = {};
        window_class.cbSize = sizeof(window_class);
        window_class.style = CS_HREDRAW | CS_VREDRAW;
        window_class.lpfnWndProc = SurfaceWindowProc;
        window_class.hInstance = GetModuleHandleW(nullptr);
        window_class.hCursor = LoadCursorW(nullptr, reinterpret_cast<LPCWSTR>(IDC_ARROW));
        window_class.lpszClassName = kClassName;
        RegisterClassExW(&window_class);
    });
}

BOOL CALLBACK FindWebviewProc(HWND hwnd, LPARAM context) {
    WCHAR class_name[128] = {};
    GetClassNameW(hwnd, class_name, ARRAYSIZE(class_name));
    if (wcscmp(class_name, L"WRY_WEBVIEW") == 0) {
        *reinterpret_cast<HWND *>(context) = hwnd;
        return FALSE;
    }
    return TRUE;
}

HWND FindWebview(HWND parent) {
    HWND found = nullptr;
    EnumChildWindows(parent, FindWebviewProc, reinterpret_cast<LPARAM>(&found));
    return found;
}

bool CreateDevice(Handle *handle) {
    UINT flags = D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT;
    D3D_FEATURE_LEVEL levels[] = {D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0};
    D3D_FEATURE_LEVEL feature = D3D_FEATURE_LEVEL_11_0;
    HRESULT hr = D3D11CreateDevice(nullptr, D3D_DRIVER_TYPE_HARDWARE, nullptr, flags, levels,
                                   ARRAYSIZE(levels), D3D11_SDK_VERSION, &handle->device,
                                   &feature, &handle->context);
    if (FAILED(hr)) {
        Log("D3D11CreateDevice failed: 0x%08lx", static_cast<unsigned long>(hr));
        return false;
    }
    ComPtr<ID3D10Multithread> multithread;
    if (SUCCEEDED(handle->device.As(&multithread))) {
        multithread->SetMultithreadProtected(TRUE);
    }
    hr = handle->device.As(&handle->video_device);
    if (FAILED(hr)) {
        Log("ID3D11VideoDevice unavailable: 0x%08lx", static_cast<unsigned long>(hr));
        return false;
    }
    hr = handle->context.As(&handle->video_context);
    if (FAILED(hr)) {
        Log("ID3D11VideoContext unavailable: 0x%08lx", static_cast<unsigned long>(hr));
        return false;
    }
    ComPtr<IDXGIDevice1> dxgi_device;
    if (SUCCEEDED(handle->device.As(&dxgi_device))) {
        dxgi_device->SetMaximumFrameLatency(1);
    }
    hr = MFCreateDXGIDeviceManager(&handle->reset_token, &handle->device_manager);
    if (FAILED(hr)) {
        Log("MFCreateDXGIDeviceManager failed: 0x%08lx", static_cast<unsigned long>(hr));
        return false;
    }
    hr = handle->device_manager->ResetDevice(handle->device.Get(), handle->reset_token);
    if (FAILED(hr)) {
        Log("ResetDevice failed: 0x%08lx", static_cast<unsigned long>(hr));
        return false;
    }
    Log("D3D11 device ready (feature %d)", static_cast<int>(feature));
    return true;
}

bool CreateSwapchain(Handle *handle) {
    int width = 0;
    int height = 0;
    if (handle->mode == SurfaceMode::Composition) {
        width = std::max(2, handle->requested_width.load());
        height = std::max(2, handle->requested_height.load());
    } else {
        RECT client = {};
        GetClientRect(handle->child, &client);
        width = static_cast<int>(std::max(2L, client.right - client.left));
        height = static_cast<int>(std::max(2L, client.bottom - client.top));
    }

    if (handle->swapchain) {
        if (width == handle->swap_width && height == handle->swap_height) {
            return true;
        }
        handle->context->OMSetRenderTargets(0, nullptr, nullptr);
        UINT flags = handle->mode == SurfaceMode::Composition
                         ? DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT
                         : 0;
        if (handle->tearing_active.load()) {
            flags |= DXGI_SWAP_CHAIN_FLAG_ALLOW_TEARING;
        }
        HRESULT hr = handle->swapchain->ResizeBuffers(0, static_cast<UINT>(width),
                                                      static_cast<UINT>(height),
                                                      DXGI_FORMAT_UNKNOWN, flags);
        if (FAILED(hr)) {
            Log("ResizeBuffers %dx%d failed: 0x%08lx", width, height,
                static_cast<unsigned long>(hr));
            return false;
        }
        handle->swap_width = width;
        handle->swap_height = height;
        return true;
    }

    ComPtr<IDXGIDevice> dxgi_device;
    CHECK_HR(handle->device.As(&dxgi_device));
    ComPtr<IDXGIAdapter> adapter;
    CHECK_HR(dxgi_device->GetAdapter(&adapter));
    ComPtr<IDXGIFactory2> factory;
    CHECK_HR(adapter->GetParent(IID_PPV_ARGS(&factory)));

    DXGI_SWAP_CHAIN_DESC1 description = {};
    description.Width = static_cast<UINT>(width);
    description.Height = static_cast<UINT>(height);
    description.Format = DXGI_FORMAT_B8G8R8A8_UNORM;
    description.SampleDesc.Count = 1;
    description.BufferUsage = DXGI_USAGE_RENDER_TARGET_OUTPUT;
    description.BufferCount = 2;
    description.SwapEffect = handle->mode == SurfaceMode::Composition
                                ? DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL
                                : DXGI_SWAP_EFFECT_FLIP_DISCARD;
    description.AlphaMode = handle->mode == SurfaceMode::Composition
                                ? DXGI_ALPHA_MODE_PREMULTIPLIED
                                : DXGI_ALPHA_MODE_IGNORE;
    description.Scaling = DXGI_SCALING_STRETCH;
    if (handle->mode == SurfaceMode::Composition) {
        description.Flags = DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT;
    }
    // Plan 08 M3: tearing presents are what let G-Sync/FreeSync follow our
    // frames instead of the other way round. The flag is fixed at creation, so
    // it is decided here and the render thread rebuilds the chain when the
    // shell changes its mind. A composition swap chain is composed by DWM, so
    // tearing there would do nothing; only the popup path asks for it.
    bool want_tearing = false;
    if (handle->mode == SurfaceMode::Popup && handle->tearing.load()) {
        // The probe lives on IDXGIFactory5, not on the factory we already hold:
        // an older runtime has no such interface, which is itself the answer.
        ComPtr<IDXGIFactory5> factory5;
        BOOL supported = FALSE;
        HRESULT probe = factory.As(&factory5);
        if (SUCCEEDED(probe)) {
            probe = factory5->CheckFeatureSupport(
                DXGI_FEATURE_PRESENT_ALLOW_TEARING, &supported, sizeof(supported));
        }
        if (SUCCEEDED(probe) && supported) {
            want_tearing = true;
            description.Flags |= DXGI_SWAP_CHAIN_FLAG_ALLOW_TEARING;
        } else {
            // Logged once per rebuild, not per frame: an adapter that cannot
            // tear is a fact about the machine, not an error to repeat.
            Log("tearing presents unavailable (0x%08lx, supported %d)",
                static_cast<unsigned long>(probe), static_cast<int>(supported));
        }
    }
    handle->tearing_active.store(want_tearing);
    HRESULT hr = E_FAIL;
    if (handle->mode == SurfaceMode::Composition) {
        hr = factory->CreateSwapChainForComposition(handle->device.Get(), &description,
                                                    nullptr, &handle->swapchain);
        if (SUCCEEDED(hr)) {
            ComPtr<IDXGISwapChain2> swapchain2;
            if (SUCCEEDED(handle->swapchain.As(&swapchain2))) {
                swapchain2->SetMaximumFrameLatency(1);
                handle->frame_waitable = swapchain2->GetFrameLatencyWaitableObject();
            }
        }
    } else {
        hr = factory->CreateSwapChainForHwnd(handle->device.Get(), handle->child,
                                             &description, nullptr, nullptr,
                                             &handle->swapchain);
        if (SUCCEEDED(hr)) {
            factory->MakeWindowAssociation(handle->child, DXGI_MWA_NO_ALT_ENTER);
        }
    }
    if (FAILED(hr)) {
        Log("swapchain creation failed: 0x%08lx", static_cast<unsigned long>(hr));
        return false;
    }
    handle->swap_width = width;
    handle->swap_height = height;
    Log("swapchain ready %dx%d (%s)", width, height,
        handle->mode == SurfaceMode::Composition ? "composition" : "popup");
    return true;
}

/// Presents the current back buffer, tearing when the chain allows it.
///
/// Tearing needs `SyncInterval = 0` and the flag on the swap chain; asking for
/// it without the flag is `DXGI_ERROR_INVALID_CALL`, so the flag is read from
/// the chain rather than from the request. `DO_NOT_WAIT` stays on both paths:
/// the decode thread must never block on the panel.
HRESULT PresentBackBuffer(Handle *handle) {
    if (handle->mode == SurfaceMode::Composition) {
        return handle->swapchain->Present(0, 0);
    }
    if (handle->tearing_active.load()) {
        return handle->swapchain->Present(0,
                                          DXGI_PRESENT_ALLOW_TEARING | DXGI_PRESENT_DO_NOT_WAIT);
    }
    return handle->swapchain->Present(1, DXGI_PRESENT_DO_NOT_WAIT);
}

bool CreateVideoProcessor(Handle *handle) {
    if (handle->processor && handle->stream_width > 0 && handle->stream_height > 0 &&
        handle->processor_width == handle->swap_width &&
        handle->processor_height == handle->swap_height) {
        return true;
    }
    D3D11_VIDEO_PROCESSOR_CONTENT_DESC content = {};
    content.InputFrameFormat = D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE;
    content.InputWidth = static_cast<UINT>(std::max(16, handle->stream_width));
    content.InputHeight = static_cast<UINT>(std::max(16, handle->stream_height));
    content.InputFrameRate.Numerator = static_cast<UINT>(std::max(1, handle->fps));
    content.InputFrameRate.Denominator = 1;
    content.OutputWidth = static_cast<UINT>(std::max(16, handle->swap_width));
    content.OutputHeight = static_cast<UINT>(std::max(16, handle->swap_height));
    content.OutputFrameRate.Numerator = static_cast<UINT>(std::max(1, handle->fps));
    content.OutputFrameRate.Denominator = 1;
    content.Usage = D3D11_VIDEO_USAGE_PLAYBACK_NORMAL;

    handle->processor.Reset();
    handle->processor_enum.Reset();
    CHECK_HR(handle->video_device->CreateVideoProcessorEnumerator(&content,
                                                                 &handle->processor_enum));
    CHECK_HR(handle->video_device->CreateVideoProcessor(handle->processor_enum.Get(), 0,
                                                        &handle->processor));
    handle->video_context->VideoProcessorSetStreamFrameFormat(
        handle->processor.Get(), 0, D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE);
    handle->video_context->VideoProcessorSetStreamOutputRate(
        handle->processor.Get(), 0, D3D11_VIDEO_PROCESSOR_OUTPUT_RATE_NORMAL, FALSE, nullptr);

    D3D11_VIDEO_PROCESSOR_COLOR_SPACE input_space = {};
    input_space.Usage = 0;        // playback
    input_space.RGB_Range = 0;    // full
    input_space.YCbCr_Matrix = 1; // BT.709
    input_space.Nominal_Range = 2; // 16-235
    handle->video_context->VideoProcessorSetStreamColorSpace(handle->processor.Get(), 0,
                                                             &input_space);
    D3D11_VIDEO_PROCESSOR_COLOR_SPACE output_space = {};
    output_space.RGB_Range = 0;
    output_space.Nominal_Range = 0;
    handle->video_context->VideoProcessorSetOutputColorSpace(handle->processor.Get(),
                                                             &output_space);
    handle->processor_width = handle->swap_width;
    handle->processor_height = handle->swap_height;
    Log("video processor ready %dx%d -> %dx%d", content.InputWidth, content.InputHeight,
        content.OutputWidth, content.OutputHeight);
    return true;
}

void ResetDecoder(Handle *handle) {
    handle->decoder.Reset();
    handle->status.store(0);
}

bool ConfigureOutputType(Handle *handle) {
    for (DWORD index = 0;; index++) {
        ComPtr<IMFMediaType> output;
        HRESULT hr = handle->decoder->GetOutputAvailableType(0, index, &output);
        if (hr == MF_E_NO_MORE_TYPES) {
            break;
        }
        if (FAILED(hr)) {
            continue;
        }
        GUID subtype = {};
        output->GetGUID(MF_MT_SUBTYPE, &subtype);
        if (subtype != MFVideoFormat_NV12) {
            continue;
        }
        hr = handle->decoder->SetOutputType(0, output.Get(), 0);
        if (SUCCEEDED(hr)) {
            UINT32 width = 0;
            UINT32 height = 0;
            MFGetAttributeSize(output.Get(), MF_MT_FRAME_SIZE, &width, &height);
            if (width > 0 && height > 0) {
                std::lock_guard<std::mutex> lock(handle->mutex);
                handle->stream_width = static_cast<int>(width);
                handle->stream_height = static_cast<int>(height);
            }
            Log("decoder output NV12 %ux%u", width, height);
            return true;
        }
    }
    Log("decoder has no NV12 output type");
    return false;
}

bool ApplyInputType(Handle *handle, const GUID &subtype, bool with_profile) {
    ComPtr<IMFMediaType> input;
    if (FAILED(MFCreateMediaType(&input))) {
        return false;
    }
    if (FAILED(input->SetGUID(MF_MT_MAJOR_TYPE, MFMediaType_Video)) ||
        FAILED(input->SetGUID(MF_MT_SUBTYPE, subtype))) {
        return false;
    }
    MFSetAttributeSize(input.Get(), MF_MT_FRAME_SIZE,
                       static_cast<UINT32>(std::max(16, handle->stream_width)),
                       static_cast<UINT32>(std::max(16, handle->stream_height)));
    MFSetAttributeRatio(input.Get(), MF_MT_FRAME_RATE,
                        static_cast<UINT32>(std::max(1, handle->fps)), 1);
    MFSetAttributeRatio(input.Get(), MF_MT_PIXEL_ASPECT_RATIO, 1, 1);
    input->SetUINT32(MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive);
    if (with_profile && handle->codec != 3) {
        input->SetUINT32(MF_MT_MPEG2_PROFILE,
                         handle->codec == 1 ? eAVEncH264VProfile_High
                                            : eAVEncH265VProfile_Main_420_8);
    }
    return SUCCEEDED(handle->decoder->SetInputType(0, input.Get(), 0));
}

bool EnsureDecoder(Handle *handle) {
    if (handle->decoder) {
        return true;
    }
    const GUID subtype = CodecSubtype(handle->codec);
    MFT_REGISTER_TYPE_INFO input_info = {MFMediaType_Video, subtype};
    MFT_REGISTER_TYPE_INFO output_info = {MFMediaType_Video, MFVideoFormat_NV12};

    IMFActivate **activates = nullptr;
    UINT32 count = 0;
    const UINT32 flag_sets[] = {
        MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER,
        MFT_ENUM_FLAG_SORTANDFILTER,
        0,
    };
    HRESULT hr = E_FAIL;
    for (UINT32 flags : flag_sets) {
        hr = MFTEnumEx(MFT_CATEGORY_VIDEO_DECODER, flags, &input_info, &output_info,
                       &activates, &count);
        if (SUCCEEDED(hr) && count > 0) {
            break;
        }
        if (activates != nullptr) {
            CoTaskMemFree(activates);
            activates = nullptr;
        }
        count = 0;
    }
    if (count == 0) {
        // Some decoder MFTs do not advertise NV12 at enumeration time.
        for (UINT32 flags : flag_sets) {
            hr = MFTEnumEx(MFT_CATEGORY_VIDEO_DECODER, flags, &input_info, nullptr,
                           &activates, &count);
            if (SUCCEEDED(hr) && count > 0) {
                break;
            }
            if (activates != nullptr) {
                CoTaskMemFree(activates);
                activates = nullptr;
            }
            count = 0;
        }
    }
    if (count == 0) {
        Log("no decoder MFT for %s (0x%08lx)", CodecName(handle->codec),
            static_cast<unsigned long>(hr));
        return false;
    }

    bool activated = false;
    for (UINT32 index = 0; index < count && !activated; index++) {
        // MF_LOW_LATENCY is an activation attribute: the decoder picks its
        // pipeline depth when it is activated, and setting the decoder's own
        // attribute store afterwards is too late (measured: the HEVC MFT keeps
        // one frame, so the glass runs a frame behind -> lag=28ms in the stats
        // line). Set it on the activate object as well.
        activates[index]->SetUINT32(MF_LOW_LATENCY, TRUE);
        hr = activates[index]->ActivateObject(IID_PPV_ARGS(&handle->decoder));
        if (FAILED(hr) || !handle->decoder) {
            continue;
        }
        ComPtr<IMFAttributes> attributes;
        if (SUCCEEDED(handle->decoder->GetAttributes(&attributes))) {
            attributes->SetUINT32(MF_SA_D3D11_AWARE, TRUE);
            attributes->SetUINT32(MF_LOW_LATENCY, TRUE);
            WCHAR name[128] = {};
            UINT32 name_length = 0;
            if (SUCCEEDED(attributes->GetString(MFT_FRIENDLY_NAME_Attribute, name,
                                                ARRAYSIZE(name), &name_length))) {
                Log("decoder candidate: %ls", name);
            }
        }
        handle->decoder->ProcessMessage(
            MFT_MESSAGE_SET_D3D_MANAGER,
            reinterpret_cast<ULONG_PTR>(handle->device_manager.Get()));
        if (ApplyInputType(handle, subtype, true) ||
            ApplyInputType(handle, subtype, false)) {
            activated = true;
        } else {
            Log("decoder candidate rejected the input type");
            handle->decoder.Reset();
        }
    }
    for (UINT32 index = 0; index < count; index++) {
        activates[index]->Release();
    }
    CoTaskMemFree(activates);
    if (!activated || !handle->decoder) {
        Log("no decoder accepted %s input", CodecName(handle->codec));
        ResetDecoder(handle);
        return false;
    }
    Log("decoder MFT activated: %s", CodecName(handle->codec));
    {
        // Without this the HEVC decoder keeps exactly one frame inside the
        // MFT: after the stream goes quiet `decoded` stays one behind `frames`
        // (measured: frames=2086 decoded=2085 queue=0). A continuous stream
        // pays one frame; typing pays until the next keystroke, which reads as
        // "I see 'a' only when I type 'b'". Low-latency mode makes the decoder
        // emit the frame it was given instead of holding it for the next one.
        ComPtr<ICodecAPI> codec_api;
        HRESULT hr_api = handle->decoder.As(&codec_api);
        VARIANT low_latency = {};
        low_latency.vt = VT_BOOL;
        low_latency.boolVal = VARIANT_TRUE;
        HRESULT hr_low = hr_api;
        if (SUCCEEDED(hr_api) && codec_api) {
            hr_low = codec_api->SetValue(&CODECAPI_AVLowLatencyMode, &low_latency);
        }
        Log("decoder low-latency mode: 0x%08lx", static_cast<unsigned long>(hr_low));
    }
    if (!ConfigureOutputType(handle)) {
        ResetDecoder(handle);
        return false;
    }
    handle->decoder->ProcessMessage(MFT_MESSAGE_COMMAND_FLUSH, 0);
    handle->decoder->ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0);
    handle->decoder->ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0);
    // A new decoder has no reference frame, so nothing it is given can be
    // decoded until an IDR arrives. The host may have sent its only IDR before
    // the viewer was ready to receive it (the first frame of a session often
    // races the hello ack), so ask for one explicitly instead of waiting for
    // the host's ten-second periodic keyframe. The shell polls this flag and
    // sends the request; deltas are dropped until the IDR lands.
    handle->needs_keyframe.store(1);
    return true;
}

// Called only on the render thread under picture_mutex.
void CapturePicture(Handle *handle, ID3D11Texture2D *buffer) {
    D3D11_TEXTURE2D_DESC desc = {};
    buffer->GetDesc(&desc);
    if (desc.Format != DXGI_FORMAT_B8G8R8A8_UNORM || desc.Width > 8192 || desc.Height > 8192 ||
        desc.Width * desc.Height > 16777216) return;
    desc.Usage = D3D11_USAGE_STAGING;
    desc.BindFlags = desc.MiscFlags = 0;
    desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ;
    ComPtr<ID3D11Texture2D> staging;
    if (FAILED(handle->device->CreateTexture2D(&desc, nullptr, &staging))) return;
    handle->context->CopyResource(staging.Get(), buffer);
    const auto header = std::string("P5\n") + std::to_string(desc.Width) + " " +
                        std::to_string(desc.Height) + "\n255\n";
    std::vector<uint8_t> result(header.begin(), header.end());
    result.resize(header.size() + desc.Width * desc.Height);
    D3D11_MAPPED_SUBRESOURCE mapped = {};
    if (FAILED(handle->context->Map(staging.Get(), 0, D3D11_MAP_READ, 0, &mapped))) return;
    for (UINT y = 0; y < desc.Height; ++y) {
        auto *row = static_cast<const uint8_t *>(mapped.pData) + y * mapped.RowPitch;
        for (UINT x = 0; x < desc.Width; ++x) {
            const auto *p = row + x * 4;
            result[header.size() + y * desc.Width + x] =
                static_cast<uint8_t>((29 * p[0] + 150 * p[1] + 77 * p[2]) >> 8);
        }
    }
    handle->context->Unmap(staging.Get(), 0);
    handle->picture.swap(result);
}

void SaveBackbuffer(Handle *handle, ID3D11Texture2D *backbuffer, uint64_t pts_us) {
    // The sharpness harness creates %TEMP%\\oyna-dump-start; that file alone
    // enables the series, so the measurement does not depend on the app
    // inheriting an environment variable through the Velopack launcher.
    if (!handle->dump_requested) {
        WCHAR temp[MAX_PATH] = {};
        GetTempPathW(MAX_PATH, temp);
        const std::wstring sentinel = std::wstring(temp) + L"oyna-dump-start";
        if (GetFileAttributesW(sentinel.c_str()) == INVALID_FILE_ATTRIBUTES) {
            return;
        }
        handle->dump_requested = true;
        handle->dump_series = true;
        Log("frame series: sentinel present, enabling dump");
    }
    if (backbuffer == nullptr) {
        return;
    }
    // One-shot mode keeps the old behaviour: the 60th presented frame.
    // Series mode watches for the sentinel the sharpness harness writes, then
    // saves every second frame with its presentation PTS in the name.
    if (!handle->dump_series) {
        if (handle->dumped || handle->presented.load() < 60) {
            return;
        }
    } else {
        if (!handle->dumping) {
            WCHAR temp[MAX_PATH] = {};
            GetTempPathW(MAX_PATH, temp);
            const std::wstring sentinel = std::wstring(temp) + L"oyna-dump-start";
            if (GetFileAttributesW(sentinel.c_str()) == INVALID_FILE_ATTRIBUTES) {
                return;
            }
            handle->dumping = true;
            Log("frame series: sentinel seen, dumping to %TEMP%\\oyna-frames");
        }
        const uint64_t now_tick = GetTickCount64();
        const bool after_gap =
            handle->dump_last_tick != 0 && now_tick - handle->dump_last_tick > 150;
        if (handle->dump_written >= 200 ||
            (!after_gap && (handle->presented.load() % 4) != 0)) {
            return;
        }
    }

    D3D11_TEXTURE2D_DESC description = {};
    backbuffer->GetDesc(&description);
    if (handle->dump_staging == nullptr || handle->dump_width != static_cast<int>(description.Width) ||
        handle->dump_height != static_cast<int>(description.Height)) {
        D3D11_TEXTURE2D_DESC staging_description = description;
        staging_description.Usage = D3D11_USAGE_STAGING;
        staging_description.BindFlags = 0;
        staging_description.CPUAccessFlags = D3D11_CPU_ACCESS_READ;
        staging_description.MiscFlags = 0;
        handle->dump_staging.Reset();
        if (FAILED(handle->device->CreateTexture2D(&staging_description, nullptr,
                                                   &handle->dump_staging)) ||
            !handle->dump_staging) {
            Log("failed to create frame dump staging texture");
            handle->dumped = true;
            return;
        }
        handle->dump_width = static_cast<int>(description.Width);
        handle->dump_height = static_cast<int>(description.Height);
    }
    handle->context->CopyResource(handle->dump_staging.Get(), backbuffer);
    D3D11_MAPPED_SUBRESOURCE mapped = {};
    if (FAILED(handle->context->Map(handle->dump_staging.Get(), 0, D3D11_MAP_READ, 0, &mapped))) {
        Log("failed to map frame dump");
        handle->dumped = true;
        return;
    }
    const int width = handle->dump_width;
    const int height = handle->dump_height;
    const size_t row_stride = (static_cast<size_t>(width) * 3 + 3) & ~static_cast<size_t>(3);
    const size_t image_size = row_stride * static_cast<size_t>(height);
    std::vector<uint8_t> bmp(54 + image_size, 0);
    auto put16 = [&bmp](size_t offset, uint16_t value) {
        bmp[offset] = static_cast<uint8_t>(value & 0xff);
        bmp[offset + 1] = static_cast<uint8_t>((value >> 8) & 0xff);
    };
    auto put32 = [&bmp](size_t offset, uint32_t value) {
        bmp[offset] = static_cast<uint8_t>(value & 0xff);
        bmp[offset + 1] = static_cast<uint8_t>((value >> 8) & 0xff);
        bmp[offset + 2] = static_cast<uint8_t>((value >> 16) & 0xff);
        bmp[offset + 3] = static_cast<uint8_t>((value >> 24) & 0xff);
    };
    bmp[0] = 'B';
    bmp[1] = 'M';
    put32(2, static_cast<uint32_t>(bmp.size()));
    put32(10, 54);
    put32(14, 40);
    put32(18, static_cast<uint32_t>(width));
    put32(22, static_cast<uint32_t>(height));
    put16(26, 1);
    put16(28, 24);
    put32(34, static_cast<uint32_t>(image_size));
    put32(38, 2835);
    put32(42, 2835);
    const auto *source_bytes = static_cast<const uint8_t *>(mapped.pData);
    for (int y = 0; y < height; y++) {
        const uint8_t *source = source_bytes + static_cast<size_t>(y) * mapped.RowPitch;
        uint8_t *destination = &bmp[54 + static_cast<size_t>(height - 1 - y) * row_stride];
        for (int x = 0; x < width; x++) {
            destination[x * 3] = source[x * 4];
            destination[x * 3 + 1] = source[x * 4 + 1];
            destination[x * 3 + 2] = source[x * 4 + 2];
        }
    }
    handle->context->Unmap(handle->dump_staging.Get(), 0);

    WCHAR temp[MAX_PATH] = {};
    GetTempPathW(MAX_PATH, temp);
    std::wstring path;
    if (handle->dump_series) {
        const std::wstring directory = std::wstring(temp) + L"oyna-frames";
        CreateDirectoryW(directory.c_str(), nullptr);
        WCHAR name[128] = {};
        swprintf_s(name, L"frame-pts=%llums.bmp",
                   static_cast<unsigned long long>(pts_us / 1000));
        path = directory + L"\\" + name;
        handle->dump_written++;
        handle->dump_last_tick = GetTickCount64();
    } else {
        path = std::wstring(temp) + L"oyna-native-windows-frame.bmp";
        handle->dumped = true;
    }
    std::ofstream file(path, std::ios::binary);
    if (file) {
        file.write(reinterpret_cast<const char *>(bmp.data()),
                   static_cast<std::streamsize>(bmp.size()));
        Log("frame dump written: %ls", path.c_str());
    } else {
        Log("frame dump write failed: %ls", path.c_str());
    }
}

/// Reads the R1 prototype's env switches once per surface.
void ConfigureReprojection(Handle *handle) {
    wchar_t enabled[8] = {};
    const DWORD length = GetEnvironmentVariableW(L"OYNA_REPROJECT", enabled, 8);
    handle->reproject_enabled = length > 0 && enabled[0] != L'0';
    if (!handle->reproject_enabled) {
        return;
    }
    wchar_t gain[16] = {};
    if (GetEnvironmentVariableW(L"OYNA_REPROJECT_GAIN", gain, 16) > 0) {
        const long parsed = std::wcstol(gain, nullptr, 10);
        if (parsed >= 0 && parsed <= 2000) {
            handle->reproject_gain = static_cast<int>(parsed);
        }
    }
    Log("reprojection enabled (gain %d px/notch)", handle->reproject_gain);
}

/// Keeps the last presented picture for the reprojection pass.
///
/// This runs after the video processor has filled the backbuffer and only when
/// the frame will actually be presented, so a prediction always starts from
/// something the person saw.
void SaveLastFrame(Handle *handle, ID3D11Texture2D *backbuffer) {
    D3D11_TEXTURE2D_DESC description = {};
    backbuffer->GetDesc(&description);
    if (handle->last_frame &&
        (handle->last_frame_width != static_cast<int>(description.Width) ||
         handle->last_frame_height != static_cast<int>(description.Height))) {
        handle->last_frame.Reset();
    }
    if (!handle->last_frame) {
        D3D11_TEXTURE2D_DESC copy = description;
        copy.Usage = D3D11_USAGE_DEFAULT;
        copy.BindFlags = 0;
        copy.CPUAccessFlags = 0;
        copy.MiscFlags = 0;
        if (FAILED(handle->device->CreateTexture2D(&copy, nullptr, &handle->last_frame))) {
            handle->reproject_enabled = false;
            Log("reprojection disabled: the last-frame copy texture failed");
            return;
        }
        handle->last_frame_width = static_cast<int>(description.Width);
        handle->last_frame_height = static_cast<int>(description.Height);
    }
    handle->context->CopyResource(handle->last_frame.Get(), backbuffer);
}

/// Shifts the last picture now and presents it; the next real frame corrects.
///
/// `units` is accumulated wheel units (120 per notch). The frame is moved by
/// `units * gain / 120` pixels; the uncovered strip is filled with a neutral
/// shade rather than a guessed edge, which is enough for the prototype.
void Reproject(Handle *handle, int units) {
    if (!handle->reproject_enabled || handle->letterboxed || !handle->last_frame ||
        !handle->swapchain) {
        return;
    }
    if (!CreateSwapchain(handle) || !CreateVideoProcessor(handle)) {
        return;
    }
    ComPtr<ID3D11Texture2D> backbuffer;
    if (FAILED(handle->swapchain->GetBuffer(0, IID_PPV_ARGS(&backbuffer)))) {
        return;
    }
    D3D11_TEXTURE2D_DESC description = {};
    backbuffer->GetDesc(&description);
    const int width = static_cast<int>(description.Width);
    const int height = static_cast<int>(description.Height);
    if (handle->last_frame_width != width || handle->last_frame_height != height) {
        return;
    }

    const int predicted = static_cast<int>(
        std::lround(static_cast<double>(units) * handle->reproject_gain / 120.0));
    const int limit = std::max(1, height / 2);
    handle->reproject_offset =
        std::clamp(handle->reproject_offset + predicted, -limit, limit);
    const int total = handle->reproject_offset;
    Log("reprojection: %d wheel units -> %d px (offset %d)", units, predicted, total);

    // A reverse scroll can bring the prediction back to zero. Repaint the
    // unshifted last frame rather than leaving the previous prediction up
    // until the next real frame.
    int destination_y = 0;
    int source_y = 0;
    int copy_height = height;
    if (total > 0) {
        destination_y = total;
        copy_height = height - total;
    } else {
        source_y = -total;
        copy_height = height + total;
    }
    if (copy_height <= 0) {
        return;
    }

    ComPtr<ID3D11RenderTargetView> target;
    if (SUCCEEDED(handle->device->CreateRenderTargetView(backbuffer.Get(), nullptr, &target))) {
        const FLOAT shade[4] = {0.07f, 0.07f, 0.09f, 1.0f};
        handle->context->ClearRenderTargetView(target.Get(), shade);
    }
    const D3D11_BOX box = {0, static_cast<UINT>(source_y), 0, static_cast<UINT>(width),
                           static_cast<UINT>(source_y + copy_height), 1};
    handle->context->CopySubresourceRegion(backbuffer.Get(), 0, 0,
                                           static_cast<UINT>(destination_y), 0,
                                           handle->last_frame.Get(), 0, &box);

    if (handle->mode == SurfaceMode::Composition && handle->frame_waitable != nullptr) {
        const DWORD ready = WaitForSingleObject(handle->frame_waitable, 0);
        if (ready != WAIT_OBJECT_0 && handle->presented.load() > 0) {
            // The panel has not consumed the previous frame; let the next
            // nudge or real frame try again instead of queuing behind it.
            return;
        }
    }
    const HRESULT hr = PresentBackBuffer(handle);
    if (SUCCEEDED(hr)) {
        handle->reprojected.fetch_add(1);
        handle->last_present_tick.store(GetTickCount64());
    }
}

bool RenderTexture(Handle *handle, ID3D11Texture2D *texture, UINT subresource,
                   uint64_t pts_us) {
    // The tearing flag is fixed when the swap chain is created, so a change
    // from the shell rebuilds it here — on the one thread that owns it.
    if (handle->swapchain_dirty.exchange(false) && handle->mode == SurfaceMode::Popup) {
        handle->context->OMSetRenderTargets(0, nullptr, nullptr);
        handle->swapchain.Reset();
        handle->swap_width = 0;
        handle->swap_height = 0;
        handle->tearing_active.store(false);
    }
    if (!CreateSwapchain(handle) || !CreateVideoProcessor(handle)) {
        return false;
    }
    ComPtr<ID3D11Texture2D> backbuffer;
    CHECK_HR(handle->swapchain->GetBuffer(0, IID_PPV_ARGS(&backbuffer)));

    // Fit the frame into the surface with one scale for both axes. A window
    // resized to an arbitrary aspect would otherwise stretch the desktop: the
    // 2560x1440 stream in a 2480x1284 client was 3% wider and 11% shorter than
    // life. A fitting rect leaves bars, which are cleared to black.
    D3D11_TEXTURE2D_DESC surface_description = {};
    backbuffer->GetDesc(&surface_description);
    D3D11_TEXTURE2D_DESC frame_description = {};
    texture->GetDesc(&frame_description);
    const int surface_width = static_cast<int>(surface_description.Width);
    const int surface_height = static_cast<int>(surface_description.Height);
    const int frame_width = static_cast<int>(frame_description.Width);
    const int frame_height = static_cast<int>(frame_description.Height);
    RECT destination = {0, 0, surface_width, surface_height};
    bool letterboxed = false;
    if (frame_width > 0 && frame_height > 0) {
        const double scale = std::min(static_cast<double>(surface_width) / frame_width,
                                      static_cast<double>(surface_height) / frame_height);
        const int width = std::clamp(static_cast<int>(std::lround(frame_width * scale)), 1,
                                     surface_width);
        const int height = std::clamp(static_cast<int>(std::lround(frame_height * scale)), 1,
                                      surface_height);
        const int left = (surface_width - width) / 2;
        const int top = (surface_height - height) / 2;
        destination = {left, top, left + width, top + height};
        letterboxed = width != surface_width || height != surface_height;
    }
    handle->letterboxed = letterboxed;
    if (letterboxed) {
        ComPtr<ID3D11RenderTargetView> target;
        if (SUCCEEDED(handle->device->CreateRenderTargetView(backbuffer.Get(), nullptr, &target))) {
            const FLOAT black[4] = {0.0f, 0.0f, 0.0f, 1.0f};
            handle->context->ClearRenderTargetView(target.Get(), black);
        }
    }
    handle->video_context->VideoProcessorSetStreamDestRect(handle->processor.Get(), 0, TRUE,
                                                           &destination);

    D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC output_description = {};
    output_description.ViewDimension = D3D11_VPOV_DIMENSION_TEXTURE2D;
    output_description.Texture2D.MipSlice = 0;
    ComPtr<ID3D11VideoProcessorOutputView> output_view;
    CHECK_HR(handle->video_device->CreateVideoProcessorOutputView(
        backbuffer.Get(), handle->processor_enum.Get(), &output_description, &output_view));

    D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC input_description = {};
    input_description.FourCC = 0;
    input_description.ViewDimension = D3D11_VPIV_DIMENSION_TEXTURE2D;
    input_description.Texture2D.MipSlice = 0;
    input_description.Texture2D.ArraySlice = subresource;
    ComPtr<ID3D11VideoProcessorInputView> input_view;
    CHECK_HR(handle->video_device->CreateVideoProcessorInputView(
        texture, handle->processor_enum.Get(), &input_description, &input_view));

    D3D11_VIDEO_PROCESSOR_STREAM stream = {};
    stream.Enable = TRUE;
    stream.pInputSurface = input_view.Get();
    HRESULT hr = handle->video_context->VideoProcessorBlt(handle->processor.Get(),
                                                          output_view.Get(), 0, 1, &stream);
    if (FAILED(hr)) {
        Log("VideoProcessorBlt failed: 0x%08lx", static_cast<unsigned long>(hr));
        return false;
    }
    if (handle->picture_requested.load()) {
        std::lock_guard<std::mutex> lock(handle->picture_mutex);
        if (handle->picture_requested.exchange(false)) {
            CapturePicture(handle, backbuffer.Get());
        }
    }
    SaveBackbuffer(handle, backbuffer.Get(), pts_us);
    // Composition: the waitable object is the pacing gate. If the panel has
    // not consumed the previous frame yet, drop this one instead of blocking
    // the decoder. Popup: present without waiting for vsync; a fullscreen or
    // minimized overlay could otherwise block Present(1, 0) indefinitely.
    if (handle->mode == SurfaceMode::Composition && handle->frame_waitable != nullptr) {
        // Never block the decode thread waiting for the compositor: a busy
        // panel should drop this frame, not add its wait to the glass-to-glass
        // delay. The first frame may arrive before the object is signaled.
        const DWORD ready = WaitForSingleObject(handle->frame_waitable, 0);
        if (ready != WAIT_OBJECT_0 && handle->presented.load() > 0) {
            handle->skipped.fetch_add(1);
            return true;
        }
    }
    if (handle->reproject_enabled) {
        SaveLastFrame(handle, backbuffer.Get());
    }
    hr = PresentBackBuffer(handle);
    if (hr == DXGI_STATUS_OCCLUDED || hr == DXGI_ERROR_WAS_STILL_DRAWING) {
        // No room in the present queue (or the window is occluded). Drop this
        // presentation but keep the decoder moving. The stall watchdog follows
        // this tick too: a hidden window is not a stalled decoder.
        handle->skipped.fetch_add(1);
        handle->last_present_tick.store(GetTickCount64());
        return true;
    }
    if (FAILED(hr)) {
        Log("Present failed: 0x%08lx", static_cast<unsigned long>(hr));
        return false;
    }
    if (handle->presented.fetch_add(1) == 0) {
        LARGE_INTEGER now{};
        QueryPerformanceCounter(&now);
        handle->first_present_qpc.store(now.QuadPart);
    }
    handle->last_present_tick.store(GetTickCount64());
    return true;
}

void DrainOutputs(Handle *handle) {
    for (;;) {
        MFT_OUTPUT_STREAM_INFO info = {};
        if (FAILED(handle->decoder->GetOutputStreamInfo(0, &info))) {
            return;
        }
        MFT_OUTPUT_DATA_BUFFER output = {};
        output.dwStreamID = 0;
        DWORD status = 0;
        HRESULT hr = handle->decoder->ProcessOutput(0, 1, &output, &status);
        if (hr == MF_E_TRANSFORM_NEED_MORE_INPUT) {
            return;
        }
        if (hr == MF_E_TRANSFORM_STREAM_CHANGE) {
            Log("decoder requested an output type change");
            if (!ConfigureOutputType(handle)) {
                handle->failures.fetch_add(1);
                handle->needs_keyframe.store(1);
                ResetDecoder(handle);
                return;
            }
            continue;
        }
        if (FAILED(hr)) {
            handle->failures.fetch_add(1);
            handle->needs_keyframe.store(1);
            Log("ProcessOutput failed: 0x%08lx", static_cast<unsigned long>(hr));
            ResetDecoder(handle);
            return;
        }
        if (output.pSample != nullptr) {
            ComPtr<IMFMediaBuffer> buffer;
            if (SUCCEEDED(output.pSample->GetBufferByIndex(0, &buffer))) {
                ComPtr<IMFDXGIBuffer> dxgi_buffer;
                ComPtr<ID3D11Texture2D> texture;
                UINT subresource = 0;
                if (SUCCEEDED(buffer.As(&dxgi_buffer)) &&
                    SUCCEEDED(dxgi_buffer->GetResource(IID_PPV_ARGS(&texture))) &&
                    SUCCEEDED(dxgi_buffer->GetSubresourceIndex(&subresource)) &&
                    texture) {
                    if (handle->decoded.fetch_add(1) == 0) {
                        LARGE_INTEGER now{};
                        QueryPerformanceCounter(&now);
                        handle->first_decoded_qpc.store(now.QuadPart);
                    }
                    LONGLONG sample_time = 0;
                    uint64_t pts_us = 0;
                    if (SUCCEEDED(output.pSample->GetSampleTime(&sample_time)) &&
                        sample_time >= 0) {
                        pts_us = static_cast<uint64_t>(sample_time / 10);
                    }
                    if (RenderTexture(handle, texture.Get(), subresource, pts_us)) {
                        if (pts_us != 0) {
                            handle->last_presented_pts.store(pts_us);
                            if (g_present_fn != nullptr) {
                                g_present_fn(pts_us);
                            }
                        }
                    }
                } else {
                    handle->failures.fetch_add(1);
                    Log("decoded buffer is not a D3D11 texture");
                }
            }
            output.pSample->Release();
        }
        if (output.pEvents != nullptr) {
            output.pEvents->Release();
        }
    }
}

/// How long a decoder may accept frames without putting one on screen before
/// we assume it is waiting for a reference frame and ask the host for an IDR.
constexpr uint64_t kDecoderStallMs = 500;
/// Never ask more often than this, however slow the link is.
constexpr uint64_t kStallRequestMs = 1000;

bool DecodeFrame(Handle *handle, const Frame &frame) {
    if (!EnsureDecoder(handle)) {
        return false;
    }
    // A decoder that lost its reference frame keeps accepting input and
    // producing nothing, so the picture stays frozen until the host's next
    // periodic keyframe (up to ten seconds). Flag the need and let the shell
    // ask for an IDR in one round trip instead.
    //
    // Only a frame that produces *no* output counts. A still screen sends no
    // frames at all, so the previous condition (a long gap since the last
    // present) fired on the first frame after every quiet period, asking for
    // an IDR every couple of seconds on an idle desktop, which reset the
    // host's still detector and burned the idle budget.
    const uint64_t now = GetTickCount64();
    const uint64_t last_present = handle->last_present_tick.load();
    const uint64_t last_stall = handle->last_stall_request.load();
    const uint64_t decoded_before = handle->decoded.load();
    ComPtr<IMFSample> sample;
    CHECK_HR(MFCreateSample(&sample));
    ComPtr<IMFMediaBuffer> buffer;
    CHECK_HR(MFCreateMemoryBuffer(static_cast<DWORD>(frame.data.size()), &buffer));
    BYTE *destination = nullptr;
    CHECK_HR(buffer->Lock(&destination, nullptr, nullptr));
    memcpy(destination, frame.data.data(), frame.data.size());
    buffer->Unlock();
    buffer->SetCurrentLength(static_cast<DWORD>(frame.data.size()));
    sample->AddBuffer(buffer.Get());
    sample->SetSampleTime(static_cast<LONGLONG>(frame.pts_us) * 10);
    sample->SetSampleDuration(10'000'000 / std::max(1, handle->fps));

    HRESULT hr = handle->decoder->ProcessInput(0, sample.Get(), 0);
    if (hr == MF_E_NOTACCEPTING) {
        DrainOutputs(handle);
        if (!handle->decoder) return false;
        hr = handle->decoder->ProcessInput(0, sample.Get(), 0);
    }
    if (FAILED(hr)) {
        handle->failures.fetch_add(1);
        handle->needs_keyframe.store(1);
        Log("ProcessInput failed: 0x%08lx", static_cast<unsigned long>(hr));
        ResetDecoder(handle);
        return false;
    }
    DrainOutputs(handle);
    if (!handle->decoder) return false;
    if (handle->decoded.load() == decoded_before && last_present != 0 &&
        now - last_present >= kDecoderStallMs && now - last_stall >= kStallRequestMs) {
        handle->last_stall_request.store(now);
        handle->needs_keyframe.store(1);
        Log("decoder stalled for %llu ms after a frame produced no output; requesting a keyframe",
            static_cast<unsigned long long>(now - last_present));
    }
    return true;
}

void RenderLoop(Handle *handle) {
    CoInitializeEx(nullptr, COINIT_MULTITHREADED);
    if (!handle->device_ready && !CreateDevice(handle)) {
        handle->status.store(2);
        return;
    }
    // The stream is negotiated before surface creation. Start the MFT
    // while WinUI attaches the panel and the host delivers its first IDR.
    // DecodeFrame retries on demand if a driver rejects the early open.
    EnsureDecoder(handle);
    handle->status.store(1);
    auto last_log = std::chrono::steady_clock::now();
    uint64_t logged_decoded = 0;
    uint64_t logged_presented = 0;
    while (!handle->stop.load()) {
        oyna::DecoderQueue::Work work;
        {
            std::unique_lock<std::mutex> lock(handle->mutex);
            handle->condition.wait_for(lock, std::chrono::milliseconds(50), [handle] {
                return handle->stop.load() || handle->queue.ready() ||
                       handle->pending_scroll.load() != 0;
            });
            if (handle->stop.load()) {
                break;
            }
            work = handle->queue.take();
        }
        // Keep COM work and driver waits off the producer lock. Only this
        // thread touches the active processor or changes decoder parameters.
        if (work.reset) {
            ResetDecoder(handle);
            if (work.settings) {
                const auto &next = *work.settings;
                handle->codec = next.codec;
                {
                    std::lock_guard<std::mutex> lock(handle->mutex);
                    if (next.width > 0) handle->stream_width = next.width;
                    if (next.height > 0) handle->stream_height = next.height;
                }
                if (next.fps > 0) handle->fps = next.fps;
                handle->processor.Reset();
            }
            handle->needs_keyframe.store(1);
            if (work.frame.data.empty()) EnsureDecoder(handle);
        }
        const Frame &frame = work.frame;
        if (!frame.data.empty()) {
            // A real frame is the truth: drop any prediction still on screen
            // and any nudge that arrived while it was queued.
            handle->pending_scroll.store(0);
            handle->reproject_offset = 0;
        } else if (handle->reproject_enabled) {
            const int units = handle->pending_scroll.exchange(0);
            if (units != 0) {
                Reproject(handle, units);
            }
        }
        if (!frame.data.empty()) {
            const bool decoded_ok = DecodeFrame(handle, frame);
            if (decoded_ok) {
                g_presented_pts_us.store(frame.pts_us);
                const auto waited = std::chrono::duration_cast<std::chrono::microseconds>(
                    std::chrono::steady_clock::now() - frame.arrived).count();
                if (waited >= 0) {
                    const uint64_t us = static_cast<uint64_t>(waited);
                    g_delay_sum_us.fetch_add(us);
                    g_delay_samples.fetch_add(1);
                    uint64_t previous = g_delay_max_us.load();
                    while (us > previous && !g_delay_max_us.compare_exchange_weak(previous, us)) {
                    }
                }
            }
            if (decoded_ok && frame.keyframe) {
                // A successfully decoded IDR satisfies the keyframe request.
                // Without this, one decoder failure makes the client drop every
                // delta and decode only the next periodic keyframe forever.
                handle->needs_keyframe.store(0);
            }
            if (handle->needs_keyframe.load()) {
                // Drop queued deltas until the next IDR; a decoder reset
                // otherwise processes unreferenced frames and produces garbage.
                std::lock_guard<std::mutex> lock(handle->mutex);
                handle->queue.skipDeltas();
            }
        }
        const auto now = std::chrono::steady_clock::now();
        if (now - last_log >= std::chrono::seconds(2)) {
            const uint64_t decoded = handle->decoded.load();
            const uint64_t presented = handle->presented.load();
            const uint64_t samples = g_delay_samples.exchange(0);
            const uint64_t sum = g_delay_sum_us.exchange(0);
            const uint64_t worst = g_delay_max_us.exchange(0);
            const long long delay_ms = samples > 0
                ? static_cast<long long>((sum / samples) / 1000)
                : 0;
            const long long worst_ms = static_cast<long long>(worst / 1000);
            size_t queued;
            {
                std::lock_guard<std::mutex> lock(handle->mutex);
                queued = handle->queue.size();
            }
            Log("frames=%llu decoded=%llu presented=%llu skipped=%llu failures=%llu status=%d queue=%zu delay=%lldms worst=%lldms",
                static_cast<unsigned long long>(handle->frames.load()),
                static_cast<unsigned long long>(decoded),
                static_cast<unsigned long long>(presented),
                static_cast<unsigned long long>(handle->skipped.load()),
                static_cast<unsigned long long>(handle->failures.load()),
                handle->status.load(), queued, delay_ms, worst_ms);
            logged_decoded = decoded;
            logged_presented = presented;
            (void)logged_decoded;
            (void)logged_presented;
            last_log = now;
        }
    }
    handle->decoder.Reset();
    handle->swapchain.Reset();
    handle->processor.Reset();
    handle->processor_enum.Reset();
    handle->device_manager.Reset();
    handle->video_context.Reset();
    handle->video_device.Reset();
    handle->context.Reset();
    handle->device.Reset();
    CoUninitialize();
}

} // namespace

extern "C" {

void oyna_native_video_win_set_log_fn(void (*function)(const char *)) {
    g_log_fn = function;
}

void oyna_native_video_win_set_input_callback(
    void (*function)(void *owner, int kind, int x, int y, int buttons, int wheel)) {
    g_input_fn = function;
}

void oyna_native_video_win_set_key_callback(
    void (*function)(void *owner, int down, unsigned int keysym)) {
    g_key_fn = function;
}

void oyna_native_video_win_set_relative_callback(void (*function)(void *owner)) {
    g_relative_release_fn = function;
}

void oyna_native_video_win_set_present_callback(void (*function)(uint64_t pts_us)) {
    g_present_fn = function;
}

void oyna_native_video_win_set_relative(void *pointer, int enabled) {
    auto *handle = static_cast<Handle *>(pointer);
    if (handle == nullptr || handle->child == nullptr) {
        return;
    }
    PostMessageW(handle->child, kRelativeMessage, enabled != 0 ? 1 : 0, 0);
}

/// Create a composition surface for a WinUI `SwapChainPanel`.
///
/// `capture_window` is the session window to keep out of screen capture in a
/// release build. The swap chain is created here so the caller can hand its
/// pointer to `ISwapChainPanelNative::SetSwapChain` before the first frame.
void *oyna_native_video_win_create_composition(void *capture_window,
                                                int width,
                                                int height,
                                                int codec,
                                                int stream_width,
                                                int stream_height,
                                                int fps) {
    auto *handle = new Handle();
    handle->mode = SurfaceMode::Composition;
    handle->capture_window = static_cast<HWND>(capture_window);
    handle->codec = codec >= 1 && codec <= 3 ? codec : 2;
    handle->stream_width = stream_width > 0 ? stream_width : 1920;
    handle->stream_height = stream_height > 0 ? stream_height : 1080;
    handle->fps = fps > 0 ? fps : 120;
    handle->requested_width.store(std::max(2, width));
    handle->requested_height.store(std::max(2, height));
    ConfigureReprojection(handle);

    HRESULT com = CoInitializeEx(nullptr, COINIT_MULTITHREADED);
    const bool com_initialized = SUCCEEDED(com);
    HRESULT hr = MFStartup(MF_VERSION, MFSTARTUP_LITE);
    handle->media_foundation_started = SUCCEEDED(hr);
    if (FAILED(hr)) {
        Log("MFStartup failed: 0x%08lx", static_cast<unsigned long>(hr));
    }
    if (!CreateDevice(handle) || !CreateSwapchain(handle)) {
        Log("composition surface creation failed");
        if (handle->media_foundation_started) {
            MFShutdown();
        }
        if (com_initialized) {
            CoUninitialize();
        }
        delete handle;
        return nullptr;
    }
    handle->device_ready = true;
    if (com_initialized) {
        CoUninitialize();
    }

    wchar_t private_flag[4] = {};
    const bool exclude_capture =
        GetEnvironmentVariableW(L"OYNA_PRESENTER_PRIVATE", private_flag, 4) > 0;
    if (exclude_capture && handle->capture_window != nullptr) {
        SetWindowDisplayAffinity(handle->capture_window, 0x11);
    }

    Log("composition surface %dx%d (codec=%d %dx%d@%d)", width, height, handle->codec,
        handle->stream_width, handle->stream_height, handle->fps);
    handle->thread = std::thread(RenderLoop, handle);
    return handle;
}

// Start with null/0, cancel with null/1, otherwise poll for a grayscale PGM.
int oyna_native_video_win_picture(void *pointer, uint8_t *out, int capacity) {
    auto *handle = static_cast<Handle *>(pointer);
    if (!handle) return -1;
    std::lock_guard<std::mutex> lock(handle->picture_mutex);
    if (!out) {
        handle->picture_requested.store(capacity == 0);
        std::vector<uint8_t>().swap(handle->picture);
        return 0;
    }
    if (handle->picture_requested.load()) return 0;
    const int size = static_cast<int>(handle->picture.size());
    if (size <= 0 || capacity < size) return -1;
    std::memcpy(out, handle->picture.data(), size);
    std::vector<uint8_t>().swap(handle->picture);
    return size;
}

/// Borrowed `IDXGISwapChain1*` for `ISwapChainPanelNative::SetSwapChain`.
void *oyna_native_video_win_swap_chain(void *pointer) {
    auto *handle = static_cast<Handle *>(pointer);
    if (handle == nullptr || handle->mode != SurfaceMode::Composition) {
        return nullptr;
    }
    return handle->swapchain.Get();
}

/// Resize the composition swap chain; the render thread applies it.
/// Plan 12 R1 prototype: shift the last picture by a wheel delta now.
///
/// `units` uses the Windows wheel unit (120 per notch); the render thread owns
/// the actual shift. Safe to call from the UI thread with a live handle.
void oyna_native_video_win_reproject(void *pointer, int dx, int dy) {
    auto *handle = static_cast<Handle *>(pointer);
    if (handle == nullptr || !handle->reproject_enabled) {
        return;
    }
    (void)dx;
    if (dy == 0) {
        return;
    }
    handle->pending_scroll.fetch_add(dy);
    handle->condition.notify_one();
}

void oyna_native_video_win_resize(void *pointer, int width, int height) {
    auto *handle = static_cast<Handle *>(pointer);
    if (handle == nullptr || handle->mode != SurfaceMode::Composition) {
        return;
    }
    handle->requested_width.store(std::max(2, width));
    handle->requested_height.store(std::max(2, height));
}

/// Win32 virtual key + scan code to the X11 keysym the host expects.
unsigned int oyna_native_video_win_keysym_for_vk(int vk, int scan) {
    return KeysymForEvent(static_cast<UINT>(vk), static_cast<UINT>(scan));
}

void *oyna_native_video_win_create(void *parent_window,
                                      int x,
                                      int y,
                                      int width,
                                      int height,
                                      int codec,
                                      int stream_width,
                                      int stream_height,
                                      int fps) {
    if (parent_window == nullptr) {
        return nullptr;
    }
    EnsureWindowClass();
    auto *handle = new Handle();
    handle->parent = static_cast<HWND>(parent_window);
    handle->codec = codec >= 1 && codec <= 3 ? codec : 2;
    handle->stream_width = stream_width > 0 ? stream_width : 1920;
    handle->stream_height = stream_height > 0 ? stream_height : 1080;
    handle->fps = fps > 0 ? fps : 120;
    ConfigureReprojection(handle);
    WCHAR dump_value[16] = {};
    handle->dump_requested =
        GetEnvironmentVariableW(L"OYNA_NATIVE_WIN_DUMP", dump_value, 16) > 0;
    handle->dump_series = handle->dump_requested && wcscmp(dump_value, L"series") == 0;

    // The JS rect is relative to the webview's client area. The native child is
    // parented to the top-level window, so account for the WebView2 child's
    // offset inside that window (frame/title bar included).
    HWND webview = FindWebview(handle->parent);
    handle->webview = webview;
    POINT origin = {0, 0};
    if (webview != nullptr) {
        ClientToScreen(webview, &origin);
    } else {
        // WinUI has no WebView2 child: the rectangle is relative to the
        // session window's client area, so anchor the overlay there.
        ClientToScreen(handle->parent, &origin);
    }
    handle->offset_x = origin.x;
    handle->offset_y = origin.y;
    Log("webview screen origin %d,%d", handle->offset_x, handle->offset_y);

    HRESULT hr = MFStartup(MF_VERSION, MFSTARTUP_LITE);
    handle->media_foundation_started = SUCCEEDED(hr);
    if (FAILED(hr)) {
        Log("MFStartup failed: 0x%08lx", static_cast<unsigned long>(hr));
    }

    handle->child = CreateWindowExW(
        WS_EX_TOOLWINDOW, kClassName, L"", WS_POPUP | WS_VISIBLE,
        handle->offset_x + x, handle->offset_y + y, std::max(2, width), std::max(2, height),
        handle->parent, nullptr, GetModuleHandleW(nullptr), nullptr);
    if (handle->child == nullptr) {
        Log("CreateWindowExW failed: %lu", GetLastError());
        delete handle;
        return nullptr;
    }
    SetWindowLongPtrW(handle->child, GWLP_USERDATA, reinterpret_cast<LONG_PTR>(handle));
    wchar_t private_flag[4] = {};
    const bool exclude_capture =
        GetEnvironmentVariableW(L"OYNA_PRESENTER_PRIVATE", private_flag, 4) > 0;
    if (exclude_capture) {
        SetWindowDisplayAffinity(handle->child, 0x11);
    }
    SetWindowPos(handle->child, HWND_TOP, handle->offset_x + x, handle->offset_y + y,
                 std::max(2, width), std::max(2, height), SWP_NOACTIVATE | SWP_SHOWWINDOW);
    Log("native windows surface %dx%d at %d,%d (codec=%d %dx%d@%d)", width, height, x, y,
        handle->codec, handle->stream_width, handle->stream_height, handle->fps);

    handle->thread = std::thread(RenderLoop, handle);
    return handle;
}

void oyna_native_video_win_destroy(void *pointer) {
    auto *handle = static_cast<Handle *>(pointer);
    if (handle == nullptr) {
        return;
    }
    if (handle->child != nullptr) {
        PostMessageW(handle->child, kRelativeMessage, 0, 0);
    }
    handle->stop.store(true);
    handle->condition.notify_all();
    if (handle->thread.joinable()) {
        handle->thread.join();
    }
    if (handle->child != nullptr) {
        DestroyWindow(handle->child);
        handle->child = nullptr;
    }
    if (handle->media_foundation_started) {
        MFShutdown();
    }
    delete handle;
}

void oyna_native_video_win_set_frame(void *pointer, int x, int y, int width, int height) {
    auto *handle = static_cast<Handle *>(pointer);
    if (handle == nullptr) {
        return;
    }
    if (handle->mode == SurfaceMode::Composition) {
        (void)x;
        (void)y;
        handle->requested_width.store(std::max(2, width));
        handle->requested_height.store(std::max(2, height));
        return;
    }
    if (handle->child == nullptr) {
        return;
    }
    POINT origin = {0, 0};
    if (handle->webview != nullptr) {
        ClientToScreen(handle->webview, &origin);
    } else if (handle->parent != nullptr) {
        ClientToScreen(handle->parent, &origin);
    }
    handle->offset_x = origin.x;
    handle->offset_y = origin.y;
    SetWindowPos(handle->child, HWND_TOP, handle->offset_x + x, handle->offset_y + y,
                 std::max(2, width), std::max(2, height), SWP_NOACTIVATE | SWP_SHOWWINDOW);
}

void oyna_native_video_win_set_visible(void *pointer, int visible) {
    auto *handle = static_cast<Handle *>(pointer);
    if (handle == nullptr) {
        return;
    }
    if (handle->mode == SurfaceMode::Composition) {
        // The SwapChainPanel owns visibility.
        (void)visible;
        return;
    }
    if (handle->child == nullptr) {
        return;
    }
    if (!visible) {
        PostMessageW(handle->child, kRelativeMessage, 0, 0);
    }
    ShowWindow(handle->child, visible ? SW_SHOWNOACTIVATE : SW_HIDE);
}

void oyna_native_video_win_configure(void *pointer,
                                        int codec,
                                        int stream_width,
                                        int stream_height,
                                        int fps) {
    auto *handle = static_cast<Handle *>(pointer);
    if (handle == nullptr) {
        return;
    }
    {
        std::lock_guard<std::mutex> lock(handle->mutex);
        handle->queue.configure({codec >= 1 && codec <= 3 ? codec : 2, stream_width, stream_height, fps});
    }
    handle->condition.notify_all();
}

/// Asks for tearing presents (plan 08 M3). The swap chain is rebuilt on the
/// render thread, so this is safe to call from the UI thread at any time.
void oyna_native_video_win_set_tearing(void *pointer, int enabled) {
    auto *handle = static_cast<Handle *>(pointer);
    if (handle == nullptr) {
        return;
    }
    const bool wanted = enabled != 0;
    if (handle->tearing.exchange(wanted) == wanted) {
        return;
    }
    handle->swapchain_dirty.store(true);
    handle->condition.notify_all();
}

/// Whether the live swap chain actually carries the tearing flag.
///
/// False when the adapter or the OS refused it, so the shell can say "this
/// machine cannot tear" instead of claiming a feature that is not running.
int oyna_native_video_win_tearing_active(void *pointer) {
    auto *handle = static_cast<Handle *>(pointer);
    if (handle == nullptr) {
        return 0;
    }
    return handle->tearing_active.load() ? 1 : 0;
}

void oyna_native_video_win_reset(void *pointer) {
    auto *handle = static_cast<Handle *>(pointer);
    if (handle == nullptr) {
        return;
    }
    {
        std::lock_guard<std::mutex> lock(handle->mutex);
        handle->queue.reset();
    }
    handle->condition.notify_all();
}

void oyna_native_video_win_push(void *pointer,
                                   const uint8_t *bytes,
                                   size_t length,
                                   uint64_t pts_us,
                                   int keyframe) {
    auto *handle = static_cast<Handle *>(pointer);
    if (handle == nullptr || bytes == nullptr || length == 0) {
        return;
    }
    Frame frame;
    frame.data.assign(bytes, bytes + length);
    frame.pts_us = pts_us;
    frame.keyframe = keyframe != 0;
    {
        std::lock_guard<std::mutex> lock(handle->mutex);
        g_newest_pts_us.store(frame.pts_us);
        frame.arrived = std::chrono::steady_clock::now();
        if (!handle->queue.push(std::move(frame))) {
            handle->failures.fetch_add(1);
        }
    }
    handle->frames.fetch_add(1);
    handle->condition.notify_all();
}

void oyna_native_video_win_stats(void *pointer,
                                    uint64_t *frames,
                                    uint64_t *decoded,
                                    uint64_t *presented,
                                    uint64_t *failures,
                                    int *status,
                                    int *needs_keyframe,
                                    int64_t *first_decoded_qpc,
                                    int64_t *first_present_qpc) {
    auto *handle = static_cast<Handle *>(pointer);
    if (first_present_qpc) {
        *first_present_qpc = handle ? handle->first_present_qpc.load() : 0;
    }
    if (first_decoded_qpc) {
        *first_decoded_qpc = handle ? handle->first_decoded_qpc.load() : 0;
    }
    if (handle == nullptr) {
        if (frames) {
            *frames = 0;
        }
        if (decoded) {
            *decoded = 0;
        }
        if (presented) {
            *presented = 0;
        }
        if (failures) {
            *failures = 0;
        }
        if (status) {
            *status = 0;
        }
        if (needs_keyframe) {
            *needs_keyframe = 0;
        }
        return;
    }
    if (frames) {
        *frames = handle->frames.load();
    }
    if (decoded) {
        *decoded = handle->decoded.load();
    }
    if (presented) {
        *presented = handle->presented.load();
    }
    if (failures) {
        *failures = handle->failures.load();
    }
    if (status) {
        *status = handle->status.load();
    }
    if (needs_keyframe) {
        // Consume the flag: a decoder that reset can show nothing until an IDR
        // arrives, and the host's periodic keyframe is up to ten seconds away.
        // The shell polls this, asks the host for a frame, and the next poll
        // must not ask again.
        std::lock_guard<std::mutex> lock(handle->mutex);
        const bool gap = handle->queue.takeGapRequest();
        *needs_keyframe = handle->needs_keyframe.exchange(0) || gap;
    }
}

} // extern "C"









