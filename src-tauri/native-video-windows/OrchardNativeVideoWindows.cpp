// Windows native video presenter for OrchardPane.
//
// A child HWND is placed above the WebView2 child window and renders decoded
// video through a DXGI flip-model swapchain. Mouse and keyboard input must keep
// reaching the webview, so the child returns HTTRANSPARENT from WM_NCHITTEST
// and is created with WS_EX_NOACTIVATE.
//
// Decode uses the Media Foundation decoder MFT (H.264 ES or HEVC ES Annex B
// with start codes, or AV1 OBUs) with a DXGI device manager. Output NV12
// textures are converted to BGRA by ID3D11VideoProcessor and presented on the
// swapchain.
//
// ---------------------------------------------------------------------------
// Threads and field ownership (WS-07)
// ---------------------------------------------------------------------------
// There are four kinds of threads that touch a Handle:
//
//   * Tauri command threads. enable/configure/reset/push/set_frame/
//     set_visible/set_relative/stats/destroy may be called from any of them;
//     push runs once per encoded frame on the stream task. These threads only
//     use the atomics, the queue (under `mutex`), and the Win32 APIs.
//   * The main/UI thread. It creates and owns `child`; SurfaceWindowProc runs
//     here. Relative-mouse and keyboard state lives here and is never touched
//     by another thread. DestroyWindow must run on this thread, so `destroy`
//     asks it to destroy the window with a synchronous message before the
//     Handle is freed.
//   * The decode/present thread (`thread`, RenderLoop). It is the only thread
//     that calls Media Foundation or D3D11, and the only writer of the decode
//     side of the Handle.
//   * Media Foundation/DXGI worker threads. They are internal to the MFT and
//     the device; they only see COM objects after the decode thread hands
//     them over.
//
// Handle fields and who may read/write them:
//
//   parent, child              Written once by create before the thread starts;
//                              `child` read by the window proc, the command
//                              threads' Win32 calls, and CreateSwapchain.
//                              Set to null only after the thread joined and the
//                              window was destroyed.
//   config (ConfigStore)       Written by configure/create (command) and by
//                              ConfigureOutputType (decode thread, the decoded
//                              frame size). Read by the window proc and the
//                              decode thread. The store has its own mutex and
//                              publishes a whole StreamConfig with a
//                              generation counter, so a reader never mixes a
//                              new width with an old height.
//   frames, decoded, presented, skipped, failures, status, needs_keyframe,
//   stop, reset_requested, last_presented_pts
//                              std::atomic; any thread.
//   mutex, condition, queue    Producers: push/destroy/configure. Consumer:
//                              the decode thread. `queue.size()` is only read
//                              while holding `mutex`; the queue is bounded to
//                              kMaxQueuedFrames and drops the oldest frame on
//                              overflow.
//   thread                     Started and joined by create/destroy only.
//   device, context, swapchain, swap_width/swap_height,
//   video_device, video_context, processor_enum, processor,
//   processor_input_width/height, processor_output_width/height,
//   device_manager, reset_token, decoder,
//   dump_requested, dumped, dump_staging, dump_width/height
//                              Decode thread only (dump_requested is written
//                              once by create before the thread starts).
//   key_chars, relative_mode, cursor_hidden, relative_last
//                              Main/UI thread only.
//   webview, offset_x/offset_y Written by create on the main thread and by
//                              set_frame on a command thread; read only by
//                              those Win32 positioning paths, never by the
//                              decode thread.
//   media_foundation (scope)   Started by create, stopped when the Handle is
//                              destroyed; MFShutdown is ordered after every
//                              decoder/device COM pointer is released.
//   g_* callbacks              Installed once by the Rust side before create
//                              and never changed afterwards.
// ---------------------------------------------------------------------------

#define NOMINMAX
#define WIN32_LEAN_AND_MEAN
#include <codecapi.h>
#include <d3d10.h>
#include <d3d11.h>
#include <dxgi1_2.h>
#include <mfapi.h>
#include <mferror.h>
#include <mfidl.h>
#include <mftransform.h>
#include <windows.h>
#include <windowsx.h>
#include <wrl/client.h>

#include <algorithm>
#include <atomic>
#include <chrono>
#include <cmath>
#include <condition_variable>
#include <cstdarg>
#include <cstdint>
#include <cstdio>
#include <cstring>
#include <deque>
#include <fstream>
#include <limits>
#include <memory>
#include <mutex>
#include <span>
#include <string>
#include <thread>
#include <unordered_map>
#include <vector>

#include "OrchardNativeVideoWindowsSupport.h"

using Microsoft::WRL::ComPtr;

namespace
{

using namespace ovwin;

void (*g_log_fn)(const char*) = nullptr;

void Log(const char* format, ...)
{
    if (g_log_fn == nullptr)
    {
        return;
    }
    char buffer[1024];
    va_list args;
    va_start(args, format);
    vsnprintf(buffer, sizeof(buffer), format, args);
    va_end(args);
    g_log_fn(buffer);
}

#define CHECK_HR(expr)                                                                             \
    do                                                                                             \
    {                                                                                              \
        HRESULT check_hr_ = (expr);                                                                \
        if (FAILED(check_hr_))                                                                     \
        {                                                                                          \
            Log("%s failed: 0x%08lx", #expr, static_cast<unsigned long>(check_hr_));               \
            return false;                                                                          \
        }                                                                                          \
    } while (0)

const char* CodecName(int codec)
{
    switch (codec)
    {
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

GUID CodecSubtype(int codec)
{
    switch (codec)
    {
    case 1:
        return MFVideoFormat_H264_ES;
    case 2:
        return MFVideoFormat_HEVC_ES;
    default:
        return kAv1Subtype;
    }
}

struct Frame
{
    std::vector<uint8_t> data;
    uint64_t pts_us = 0;
    bool keyframe = false;
};

// CoInitializeEx/CoUninitialize for the decode thread: one call, one matching
// uninitialize on every exit path.
class ComScope
{
  public:
    explicit ComScope(DWORD model) : result_(CoInitializeEx(nullptr, model)) {}
    ~ComScope()
    {
        if (SUCCEEDED(result_))
        {
            CoUninitialize();
        }
    }
    ComScope(const ComScope&) = delete;
    ComScope& operator=(const ComScope&) = delete;

    bool ok() const
    {
        return SUCCEEDED(result_);
    }
    HRESULT result() const
    {
        return result_;
    }

  private:
    HRESULT result_;
};

// MFStartup/MFShutdown for the whole Handle lifetime. Must be declared before
// the COM members in Handle so it is destroyed after them.
class MediaFoundationScope
{
  public:
    MediaFoundationScope() = default;
    ~MediaFoundationScope()
    {
        if (started_)
        {
            MFShutdown();
        }
    }
    MediaFoundationScope(const MediaFoundationScope&) = delete;
    MediaFoundationScope& operator=(const MediaFoundationScope&) = delete;

    bool Start()
    {
        if (!started_)
        {
            started_ = SUCCEEDED(MFStartup(MF_VERSION, MFSTARTUP_LITE));
        }
        return started_;
    }

  private:
    bool started_ = false;
};

struct Handle
{
    HWND parent = nullptr;
    HWND child = nullptr;

    ConfigStore config;

    std::atomic<uint64_t> frames{0};
    std::atomic<uint64_t> decoded{0};
    std::atomic<uint64_t> presented{0};
    std::atomic<uint64_t> skipped{0};
    std::atomic<uint64_t> failures{0};
    std::atomic<int> status{0};
    std::atomic<int> needs_keyframe{0};
    std::atomic<bool> stop{false};
    std::atomic<bool> reset_requested{false};

    std::mutex mutex;
    std::condition_variable condition;
    std::deque<Frame> queue;

    std::thread thread;

    MediaFoundationScope media_foundation;

    ComPtr<ID3D11Device> device;
    ComPtr<ID3D11DeviceContext> context;
    ComPtr<IDXGISwapChain1> swapchain;
    ComPtr<ID3D11VideoDevice> video_device;
    ComPtr<ID3D11VideoContext> video_context;
    ComPtr<ID3D11VideoProcessorEnumerator> processor_enum;
    ComPtr<ID3D11VideoProcessor> processor;
    int processor_input_width = 0;
    int processor_input_height = 0;
    int processor_output_width = 0;
    int processor_output_height = 0;
    ComPtr<IMFDXGIDeviceManager> device_manager;
    ComPtr<IMFTransform> decoder;
    UINT reset_token = 0;
    int swap_width = 0;
    int swap_height = 0;
    int offset_x = 0;
    int offset_y = 0;
    HWND webview = nullptr;
    std::unordered_map<UINT, WCHAR> key_chars;
    bool relative_mode = false;
    bool cursor_hidden = false;
    POINT relative_last = {0, 0};
    std::atomic<uint64_t> last_presented_pts{0};
    bool dump_requested = false;
    bool dumped = false;
    ComPtr<ID3D11Texture2D> dump_staging;
    int dump_width = 0;
    int dump_height = 0;
};

std::once_flag g_class_once;
constexpr wchar_t kClassName[] = L"OrchardNativeVideoSurface";
constexpr UINT kRelativeMessage = WM_APP + 1;
constexpr UINT kDestroyMessage = WM_APP + 2;
constexpr LPARAM kInjectedExtraInfo = 0x4F524348;

void (*g_input_fn)(int kind, int x, int y, int buttons, int wheel) = nullptr;
void (*g_key_fn)(int down, unsigned int keysym) = nullptr;
void (*g_relative_release_fn)() = nullptr;
void (*g_present_fn)(uint64_t pts_us) = nullptr;

unsigned int SpecialKeysym(UINT vk)
{
    switch (vk)
    {
    case VK_RETURN:
        return 0xFF0D;
    case VK_TAB:
        return 0xFF09;
    case VK_BACK:
        return 0xFF08;
    case VK_ESCAPE:
        return 0xFF1B;
    case VK_DELETE:
        return 0xFFFF;
    case VK_INSERT:
        return 0xFF63;
    case VK_HOME:
        return 0xFF50;
    case VK_END:
        return 0xFF57;
    case VK_PRIOR:
        return 0xFF55;
    case VK_NEXT:
        return 0xFF56;
    case VK_LEFT:
        return 0xFF51;
    case VK_UP:
        return 0xFF52;
    case VK_RIGHT:
        return 0xFF53;
    case VK_DOWN:
        return 0xFF54;
    case VK_F1:
        return 0xFFBE;
    case VK_F2:
        return 0xFFBF;
    case VK_F3:
        return 0xFFC0;
    case VK_F4:
        return 0xFFC1;
    case VK_F5:
        return 0xFFC2;
    case VK_F6:
        return 0xFFC3;
    case VK_F7:
        return 0xFFC4;
    case VK_F8:
        return 0xFFC5;
    case VK_F9:
        return 0xFFC6;
    case VK_F10:
        return 0xFFC7;
    case VK_F11:
        return 0xFFC8;
    case VK_F12:
        return 0xFFC9;
    case VK_SHIFT:
        return 0xFFE1;
    case VK_CONTROL:
        return 0xFFE3;
    case VK_MENU:
        return 0xFFE9;
    case VK_LWIN:
        return 0xFFE7;
    case VK_RWIN:
        return 0xFFE8;
    case VK_CAPITAL:
        return 0xFFE5;
    default:
        return 0;
    }
}

unsigned int KeysymForEvent(UINT vk, UINT scan)
{
    const unsigned int special = SpecialKeysym(vk);
    if (special != 0)
    {
        return special;
    }
    BYTE state[256] = {};
    GetKeyboardState(state);
    WCHAR buffer[4] = {};
    const int count = ToUnicode(vk, scan, state, buffer, 4, 0);
    if (count > 0)
    {
        return static_cast<unsigned int>(buffer[0]);
    }
    return 0;
}

void CenterCursor(HWND hwnd, POINT* center)
{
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

void SetRelativeMode(Handle* handle, bool enabled)
{
    if (handle == nullptr || handle->child == nullptr || handle->relative_mode == enabled)
    {
        return;
    }
    handle->relative_mode = enabled;
    if (enabled)
    {
        SetForegroundWindow(handle->child);
        SetFocus(handle->child);
        SetCapture(handle->child);
        CenterCursor(handle->child, &handle->relative_last);
        if (!handle->cursor_hidden)
        {
            ShowCursor(FALSE);
            handle->cursor_hidden = true;
        }
        SetCursor(nullptr);
        Log("relative mouse enabled");
    }
    else
    {
        if (GetCapture() == handle->child)
        {
            ReleaseCapture();
        }
        if (handle->cursor_hidden)
        {
            ShowCursor(TRUE);
            handle->cursor_hidden = false;
        }
        SetCursor(LoadCursorW(nullptr, reinterpret_cast<LPCWSTR>(IDC_ARROW)));
        handle->relative_last = {0, 0};
        Log("relative mouse disabled");
    }
}

void ReleaseRelative(Handle* handle)
{
    if (handle == nullptr || !handle->relative_mode)
    {
        return;
    }
    SetRelativeMode(handle, false);
    if (g_relative_release_fn != nullptr)
    {
        g_relative_release_fn();
    }
}

LRESULT CALLBACK SurfaceWindowProc(HWND hwnd, UINT message, WPARAM wparam, LPARAM lparam)
{
    auto* handle = reinterpret_cast<Handle*>(GetWindowLongPtrW(hwnd, GWLP_USERDATA));
    if (!InSendMessage() && GetMessageExtraInfo() == kInjectedExtraInfo &&
        ((message >= WM_MOUSEFIRST && message <= WM_MOUSELAST) ||
         (message >= WM_KEYFIRST && message <= WM_KEYLAST)))
    {
        // Ignore input synthesized by our own host. On a loopback connection
        // this prevents injected events from being read back as new input.
        return 0;
    }
    switch (message)
    {
    case WM_ERASEBKGND:
        return 1;
    case WM_MOUSEACTIVATE:
        return MA_ACTIVATE;
    case kRelativeMessage:
        SetRelativeMode(handle, wparam != 0);
        return 0;
    case kDestroyMessage:
        // DestroyWindow runs on the thread that created the window (the main
        // thread). destroy() sends this synchronously and only frees the
        // Handle afterwards, so the window proc can never see a dangling
        // pointer.
        DestroyWindow(hwnd);
        return 0;
    case WM_SETCURSOR:
        if (handle != nullptr && handle->relative_mode)
        {
            SetCursor(nullptr);
            return TRUE;
        }
        return DefWindowProcW(hwnd, message, wparam, lparam);
    case WM_KILLFOCUS:
    case WM_CAPTURECHANGED:
        ReleaseRelative(handle);
        return 0;
    case WM_KEYDOWN:
    case WM_SYSKEYDOWN:
    case WM_KEYUP:
    case WM_SYSKEYUP:
        if (handle != nullptr && handle->relative_mode && wparam == VK_ESCAPE &&
            (message == WM_KEYDOWN || message == WM_SYSKEYDOWN))
        {
            // Release capture but still forward Esc so the host/game sees it.
            ReleaseRelative(handle);
        }
        if (handle != nullptr && g_key_fn != nullptr)
        {
            const auto vk = static_cast<UINT>(wparam);
            const auto scan = static_cast<UINT>((lparam >> 16) & 0xff);
            unsigned int keysym = 0;
            if (message == WM_KEYDOWN || message == WM_SYSKEYDOWN)
            {
                keysym = KeysymForEvent(vk, scan);
                if (keysym != 0)
                {
                    handle->key_chars[vk] = static_cast<WCHAR>(keysym);
                }
            }
            else
            {
                const auto found = handle->key_chars.find(vk);
                if (found != handle->key_chars.end())
                {
                    keysym = found->second;
                    handle->key_chars.erase(found);
                }
                else
                {
                    keysym = KeysymForEvent(vk, scan);
                }
            }
            if (keysym != 0)
            {
                g_key_fn((message == WM_KEYDOWN || message == WM_SYSKEYDOWN) ? 1 : 0, keysym);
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
        if (handle != nullptr && g_input_fn != nullptr)
        {
            int buttons = 0;
            if (wparam & MK_LBUTTON)
            {
                buttons |= 1;
            }
            if (wparam & MK_RBUTTON)
            {
                buttons |= 2;
            }
            if (wparam & MK_MBUTTON)
            {
                buttons |= 4;
            }
            const int wheel = message == WM_MOUSEWHEEL ? GET_WHEEL_DELTA_WPARAM(wparam) : 0;
            if (handle->relative_mode)
            {
                if (message == WM_MOUSEMOVE)
                {
                    POINT screen = {GET_X_LPARAM(lparam), GET_Y_LPARAM(lparam)};
                    ClientToScreen(hwnd, &screen);
                    int delta_x = screen.x - handle->relative_last.x;
                    int delta_y = screen.y - handle->relative_last.y;
                    POINT center = {0, 0};
                    CenterCursor(hwnd, &center);
                    handle->relative_last = center;
                    if (delta_x != 0 || delta_y != 0)
                    {
                        delta_x = std::clamp(delta_x, -32767, 32767);
                        delta_y = std::clamp(delta_y, -32767, 32767);
                        g_input_fn(4, delta_x, delta_y, buttons, 0);
                    }
                }
                else
                {
                    g_input_fn(4, 0, 0, buttons, wheel);
                }
                return 0;
            }
            if (message == WM_LBUTTONDOWN || message == WM_RBUTTONDOWN || message == WM_MBUTTONDOWN)
            {
                SetForegroundWindow(hwnd);
                SetFocus(hwnd);
            }
            POINT point = {GET_X_LPARAM(lparam), GET_Y_LPARAM(lparam)};
            if (message == WM_MOUSEWHEEL)
            {
                ScreenToClient(hwnd, &point);
            }
            int action = 0;
            switch (message)
            {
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
            const int client_width = static_cast<int>(std::max(1L, client.right - client.left));
            const int client_height = static_cast<int>(std::max(1L, client.bottom - client.top));
            // The stream size is published by configure()/the decoder with a
            // generation counter; one snapshot keeps width and height from the
            // same publication.
            const StreamConfig config = handle->config.Snapshot();
            if (config.stream_width > 0 && config.stream_height > 0)
            {
                const double scale =
                    std::min(static_cast<double>(client_width) / config.stream_width,
                             static_cast<double>(client_height) / config.stream_height);
                if (scale > 0.0)
                {
                    const int content_width =
                        static_cast<int>(std::lround(config.stream_width * scale));
                    const int content_height =
                        static_cast<int>(std::lround(config.stream_height * scale));
                    const int offset_x = (client_width - content_width) / 2;
                    const int offset_y = (client_height - content_height) / 2;
                    framebuffer_x = static_cast<int>(std::lround((point.x - offset_x) / scale));
                    framebuffer_y = static_cast<int>(std::lround((point.y - offset_y) / scale));
                    framebuffer_x = std::clamp(framebuffer_x, 0, config.stream_width - 1);
                    framebuffer_y = std::clamp(framebuffer_y, 0, config.stream_height - 1);
                }
            }
            g_input_fn(action, framebuffer_x, framebuffer_y, buttons, wheel);
        }
        return 0;
    default:
        return DefWindowProcW(hwnd, message, wparam, lparam);
    }
}
void EnsureWindowClass()
{
    std::call_once(g_class_once,
                   []
                   {
                       WNDCLASSEXW window_class = {};
                       window_class.cbSize = sizeof(window_class);
                       window_class.style = CS_HREDRAW | CS_VREDRAW;
                       window_class.lpfnWndProc = SurfaceWindowProc;
                       window_class.hInstance = GetModuleHandleW(nullptr);
                       window_class.hCursor =
                           LoadCursorW(nullptr, reinterpret_cast<LPCWSTR>(IDC_ARROW));
                       window_class.lpszClassName = kClassName;
                       RegisterClassExW(&window_class);
                   });
}

BOOL CALLBACK FindWebviewProc(HWND hwnd, LPARAM context)
{
    WCHAR class_name[128] = {};
    GetClassNameW(hwnd, class_name, ARRAYSIZE(class_name));
    if (wcscmp(class_name, L"WRY_WEBVIEW") == 0)
    {
        *reinterpret_cast<HWND*>(context) = hwnd;
        return FALSE;
    }
    return TRUE;
}

HWND FindWebview(HWND parent)
{
    HWND found = nullptr;
    EnumChildWindows(parent, FindWebviewProc, reinterpret_cast<LPARAM>(&found));
    return found;
}

bool CreateDevice(Handle* handle)
{
    UINT flags = D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT;
    D3D_FEATURE_LEVEL levels[] = {D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0};
    D3D_FEATURE_LEVEL feature = D3D_FEATURE_LEVEL_11_0;
    HRESULT hr = D3D11CreateDevice(nullptr, D3D_DRIVER_TYPE_HARDWARE, nullptr, flags, levels,
                                   ARRAYSIZE(levels), D3D11_SDK_VERSION, &handle->device, &feature,
                                   &handle->context);
    if (FAILED(hr))
    {
        Log("D3D11CreateDevice failed: 0x%08lx", static_cast<unsigned long>(hr));
        return false;
    }
    ComPtr<ID3D10Multithread> multithread;
    if (SUCCEEDED(handle->device.As(&multithread)))
    {
        multithread->SetMultithreadProtected(TRUE);
    }
    hr = handle->device.As(&handle->video_device);
    if (FAILED(hr))
    {
        Log("ID3D11VideoDevice unavailable: 0x%08lx", static_cast<unsigned long>(hr));
        return false;
    }
    hr = handle->context.As(&handle->video_context);
    if (FAILED(hr))
    {
        Log("ID3D11VideoContext unavailable: 0x%08lx", static_cast<unsigned long>(hr));
        return false;
    }
    ComPtr<IDXGIDevice1> dxgi_device;
    if (SUCCEEDED(handle->device.As(&dxgi_device)))
    {
        dxgi_device->SetMaximumFrameLatency(1);
    }
    hr = MFCreateDXGIDeviceManager(&handle->reset_token, &handle->device_manager);
    if (FAILED(hr))
    {
        Log("MFCreateDXGIDeviceManager failed: 0x%08lx", static_cast<unsigned long>(hr));
        return false;
    }
    hr = handle->device_manager->ResetDevice(handle->device.Get(), handle->reset_token);
    if (FAILED(hr))
    {
        Log("ResetDevice failed: 0x%08lx", static_cast<unsigned long>(hr));
        return false;
    }
    Log("D3D11 device ready (feature %d)", static_cast<int>(feature));
    return true;
}

bool CreateSwapchain(Handle* handle)
{
    RECT client = {};
    GetClientRect(handle->child, &client);
    const int width = static_cast<int>(std::max(2L, client.right - client.left));
    const int height = static_cast<int>(std::max(2L, client.bottom - client.top));

    if (handle->swapchain)
    {
        if (width == handle->swap_width && height == handle->swap_height)
        {
            return true;
        }
        handle->context->OMSetRenderTargets(0, nullptr, nullptr);
        HRESULT hr = handle->swapchain->ResizeBuffers(
            0, static_cast<UINT>(width), static_cast<UINT>(height), DXGI_FORMAT_UNKNOWN, 0);
        if (FAILED(hr))
        {
            Log("ResizeBuffers failed: 0x%08lx", static_cast<unsigned long>(hr));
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
    description.SwapEffect = DXGI_SWAP_EFFECT_FLIP_DISCARD;
    description.AlphaMode = DXGI_ALPHA_MODE_IGNORE;
    description.Scaling = DXGI_SCALING_STRETCH;
    HRESULT hr = factory->CreateSwapChainForHwnd(handle->device.Get(), handle->child, &description,
                                                 nullptr, nullptr, &handle->swapchain);
    if (FAILED(hr))
    {
        Log("CreateSwapChainForHwnd failed: 0x%08lx", static_cast<unsigned long>(hr));
        return false;
    }
    factory->MakeWindowAssociation(handle->child, DXGI_MWA_NO_ALT_ENTER);
    handle->swap_width = width;
    handle->swap_height = height;
    Log("swapchain ready %dx%d", width, height);
    return true;
}

bool CreateVideoProcessor(Handle* handle, const StreamConfig& config)
{
    const int input_width = std::clamp(config.stream_width, 16, kMaxStreamDimension);
    const int input_height = std::clamp(config.stream_height, 16, kMaxStreamDimension);
    const int output_width = std::clamp(handle->swap_width, 16, kMaxWindowExtent);
    const int output_height = std::clamp(handle->swap_height, 16, kMaxWindowExtent);
    const int fps = std::clamp(config.fps, 1, kMaxFps);

    // The processor fixes its input/output sizes at creation time, so a
    // resolution change has to recreate it.
    if (handle->processor && handle->processor_enum &&
        handle->processor_input_width == input_width &&
        handle->processor_input_height == input_height &&
        handle->processor_output_width == output_width &&
        handle->processor_output_height == output_height)
    {
        return true;
    }

    D3D11_VIDEO_PROCESSOR_CONTENT_DESC content = {};
    content.InputFrameFormat = D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE;
    content.InputWidth = static_cast<UINT>(input_width);
    content.InputHeight = static_cast<UINT>(input_height);
    content.InputFrameRate.Numerator = static_cast<UINT>(fps);
    content.InputFrameRate.Denominator = 1;
    content.OutputWidth = static_cast<UINT>(output_width);
    content.OutputHeight = static_cast<UINT>(output_height);
    content.OutputFrameRate.Numerator = static_cast<UINT>(fps);
    content.OutputFrameRate.Denominator = 1;
    content.Usage = D3D11_VIDEO_USAGE_PLAYBACK_NORMAL;

    handle->processor.Reset();
    handle->processor_enum.Reset();
    handle->processor_input_width = 0;
    handle->processor_input_height = 0;
    handle->processor_output_width = 0;
    handle->processor_output_height = 0;
    CHECK_HR(
        handle->video_device->CreateVideoProcessorEnumerator(&content, &handle->processor_enum));
    CHECK_HR(handle->video_device->CreateVideoProcessor(handle->processor_enum.Get(), 0,
                                                        &handle->processor));
    handle->video_context->VideoProcessorSetStreamFrameFormat(handle->processor.Get(), 0,
                                                              D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE);
    handle->video_context->VideoProcessorSetStreamOutputRate(
        handle->processor.Get(), 0, D3D11_VIDEO_PROCESSOR_OUTPUT_RATE_NORMAL, FALSE, nullptr);

    D3D11_VIDEO_PROCESSOR_COLOR_SPACE input_space = {};
    input_space.Usage = 0;         // playback
    input_space.RGB_Range = 0;     // full
    input_space.YCbCr_Matrix = 1;  // BT.709
    input_space.Nominal_Range = 2; // 16-235
    handle->video_context->VideoProcessorSetStreamColorSpace(handle->processor.Get(), 0,
                                                             &input_space);
    D3D11_VIDEO_PROCESSOR_COLOR_SPACE output_space = {};
    output_space.RGB_Range = 0;
    output_space.Nominal_Range = 0;
    handle->video_context->VideoProcessorSetOutputColorSpace(handle->processor.Get(),
                                                             &output_space);
    handle->processor_input_width = input_width;
    handle->processor_input_height = input_height;
    handle->processor_output_width = output_width;
    handle->processor_output_height = output_height;
    Log("video processor ready %dx%d -> %dx%d", content.InputWidth, content.InputHeight,
        content.OutputWidth, content.OutputHeight);
    return true;
}

void ResetDecoder(Handle* handle)
{
    handle->decoder.Reset();
    handle->status.store(0);
}

bool ConfigureOutputType(Handle* handle, StreamConfig* config)
{
    for (DWORD index = 0;; index++)
    {
        ComPtr<IMFMediaType> output;
        HRESULT hr = handle->decoder->GetOutputAvailableType(0, index, &output);
        if (hr == MF_E_NO_MORE_TYPES)
        {
            break;
        }
        if (FAILED(hr))
        {
            continue;
        }
        GUID subtype = {};
        output->GetGUID(MF_MT_SUBTYPE, &subtype);
        if (subtype != MFVideoFormat_NV12)
        {
            continue;
        }
        hr = handle->decoder->SetOutputType(0, output.Get(), 0);
        if (SUCCEEDED(hr))
        {
            UINT32 width = 0;
            UINT32 height = 0;
            MFGetAttributeSize(output.Get(), MF_MT_FRAME_SIZE, &width, &height);
            if (width > 0 && height > 0)
            {
                // The decoder's actual output size wins over the configure()
                // hint. Publish it so the window proc maps pointer coordinates
                // against the real frame, not the requested one.
                config->stream_width = std::clamp(static_cast<int>(width), 1, kMaxStreamDimension);
                config->stream_height =
                    std::clamp(static_cast<int>(height), 1, kMaxStreamDimension);
                handle->config.PublishStreamSize(config->stream_width, config->stream_height);
            }
            Log("decoder output NV12 %ux%u", width, height);
            return true;
        }
    }
    Log("decoder has no NV12 output type");
    return false;
}

bool ApplyInputType(Handle* handle, const StreamConfig& config, const GUID& subtype,
                    bool with_profile)
{
    ComPtr<IMFMediaType> input;
    if (FAILED(MFCreateMediaType(&input)))
    {
        return false;
    }
    if (FAILED(input->SetGUID(MF_MT_MAJOR_TYPE, MFMediaType_Video)) ||
        FAILED(input->SetGUID(MF_MT_SUBTYPE, subtype)))
    {
        return false;
    }
    MFSetAttributeSize(
        input.Get(), MF_MT_FRAME_SIZE,
        static_cast<UINT32>(std::clamp(config.stream_width, 16, kMaxStreamDimension)),
        static_cast<UINT32>(std::clamp(config.stream_height, 16, kMaxStreamDimension)));
    MFSetAttributeRatio(input.Get(), MF_MT_FRAME_RATE,
                        static_cast<UINT32>(std::clamp(config.fps, 1, kMaxFps)), 1);
    MFSetAttributeRatio(input.Get(), MF_MT_PIXEL_ASPECT_RATIO, 1, 1);
    input->SetUINT32(MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive);
    if (with_profile && config.codec != 3)
    {
        input->SetUINT32(MF_MT_MPEG2_PROFILE, config.codec == 1 ? eAVEncH264VProfile_High
                                                                : eAVEncH265VProfile_Main_420_8);
    }
    return SUCCEEDED(handle->decoder->SetInputType(0, input.Get(), 0));
}

std::vector<ComPtr<IMFActivate>> EnumerateDecoders(const MFT_REGISTER_TYPE_INFO& input_info,
                                                   const MFT_REGISTER_TYPE_INFO* output_info,
                                                   HRESULT* last_result)
{
    std::vector<ComPtr<IMFActivate>> result;
    const UINT32 flag_sets[] = {
        MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER,
        MFT_ENUM_FLAG_SORTANDFILTER,
        0,
    };
    IMFActivate** activates = nullptr;
    UINT32 count = 0;
    HRESULT hr = E_FAIL;
    for (UINT32 flags : flag_sets)
    {
        hr = MFTEnumEx(MFT_CATEGORY_VIDEO_DECODER, flags, &input_info, output_info, &activates,
                       &count);
        if (SUCCEEDED(hr) && count > 0)
        {
            break;
        }
        if (activates != nullptr)
        {
            CoTaskMemFree(activates);
            activates = nullptr;
        }
        count = 0;
    }
    *last_result = hr;
    if (count == 0)
    {
        return result;
    }
    // MFTEnumEx hands back an array of owned references. Adopt each one into a
    // ComPtr so every error path releases it, then free the array itself.
    result.resize(count);
    for (UINT32 index = 0; index < count; ++index)
    {
        result[index].Attach(activates[index]);
    }
    CoTaskMemFree(activates);
    return result;
}

bool EnsureDecoder(Handle* handle, StreamConfig* config)
{
    if (handle->decoder)
    {
        return true;
    }
    const GUID subtype = CodecSubtype(config->codec);
    const MFT_REGISTER_TYPE_INFO input_info = {MFMediaType_Video, subtype};
    const MFT_REGISTER_TYPE_INFO output_info = {MFMediaType_Video, MFVideoFormat_NV12};

    HRESULT hr = E_FAIL;
    std::vector<ComPtr<IMFActivate>> activates = EnumerateDecoders(input_info, &output_info, &hr);
    if (activates.empty())
    {
        // Some decoder MFTs do not advertise NV12 at enumeration time.
        activates = EnumerateDecoders(input_info, nullptr, &hr);
    }
    if (activates.empty())
    {
        Log("no decoder MFT for %s (0x%08lx)", CodecName(config->codec),
            static_cast<unsigned long>(hr));
        return false;
    }

    bool activated = false;
    for (ComPtr<IMFActivate>& activate : activates)
    {
        hr = activate->ActivateObject(IID_PPV_ARGS(&handle->decoder));
        if (FAILED(hr) || !handle->decoder)
        {
            handle->decoder.Reset();
            continue;
        }
        ComPtr<IMFAttributes> attributes;
        if (SUCCEEDED(handle->decoder->GetAttributes(&attributes)))
        {
            attributes->SetUINT32(MF_SA_D3D11_AWARE, TRUE);
            attributes->SetUINT32(MF_LOW_LATENCY, TRUE);
            WCHAR name[128] = {};
            UINT32 name_length = 0;
            if (SUCCEEDED(attributes->GetString(MFT_FRIENDLY_NAME_Attribute, name, ARRAYSIZE(name),
                                                &name_length)))
            {
                Log("decoder candidate: %ls", name);
            }
        }
        handle->decoder->ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER,
                                        reinterpret_cast<ULONG_PTR>(handle->device_manager.Get()));
        if (ApplyInputType(handle, *config, subtype, true) ||
            ApplyInputType(handle, *config, subtype, false))
        {
            activated = true;
            break;
        }
        Log("decoder candidate rejected the input type");
        handle->decoder.Reset();
    }
    if (!activated || !handle->decoder)
    {
        Log("no decoder accepted %s input", CodecName(config->codec));
        ResetDecoder(handle);
        return false;
    }
    Log("decoder MFT activated: %s", CodecName(config->codec));
    if (!ConfigureOutputType(handle, config))
    {
        ResetDecoder(handle);
        return false;
    }
    handle->decoder->ProcessMessage(MFT_MESSAGE_COMMAND_FLUSH, 0);
    handle->decoder->ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0);
    handle->decoder->ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0);
    handle->needs_keyframe.store(0);
    return true;
}

void SaveBackbuffer(Handle* handle, ID3D11Texture2D* backbuffer)
{
    if (!handle->dump_requested || handle->dumped || handle->presented.load() < 60 ||
        backbuffer == nullptr)
    {
        return;
    }
    D3D11_TEXTURE2D_DESC description = {};
    backbuffer->GetDesc(&description);
    if (handle->dump_staging == nullptr ||
        handle->dump_width != static_cast<int>(description.Width) ||
        handle->dump_height != static_cast<int>(description.Height))
    {
        D3D11_TEXTURE2D_DESC staging_description = description;
        staging_description.Usage = D3D11_USAGE_STAGING;
        staging_description.BindFlags = 0;
        staging_description.CPUAccessFlags = D3D11_CPU_ACCESS_READ;
        staging_description.MiscFlags = 0;
        handle->dump_staging.Reset();
        if (FAILED(handle->device->CreateTexture2D(&staging_description, nullptr,
                                                   &handle->dump_staging)) ||
            !handle->dump_staging)
        {
            Log("failed to create frame dump staging texture");
            handle->dumped = true;
            return;
        }
        handle->dump_width = static_cast<int>(description.Width);
        handle->dump_height = static_cast<int>(description.Height);
    }
    handle->context->CopyResource(handle->dump_staging.Get(), backbuffer);
    D3D11_MAPPED_SUBRESOURCE mapped = {};
    if (FAILED(handle->context->Map(handle->dump_staging.Get(), 0, D3D11_MAP_READ, 0, &mapped)))
    {
        Log("failed to map frame dump");
        handle->dumped = true;
        return;
    }
    const int width = handle->dump_width;
    const int height = handle->dump_height;
    const size_t row_stride = (static_cast<size_t>(width) * 3 + 3) & ~static_cast<size_t>(3);
    const size_t image_size = row_stride * static_cast<size_t>(height);
    std::vector<uint8_t> bmp(54 + image_size, 0);
    auto put16 = [&bmp](size_t offset, uint16_t value)
    {
        bmp[offset] = static_cast<uint8_t>(value & 0xff);
        bmp[offset + 1] = static_cast<uint8_t>((value >> 8) & 0xff);
    };
    auto put32 = [&bmp](size_t offset, uint32_t value)
    {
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
    const auto* source_bytes = static_cast<const uint8_t*>(mapped.pData);
    for (int y = 0; y < height; y++)
    {
        const uint8_t* source = source_bytes + static_cast<size_t>(y) * mapped.RowPitch;
        uint8_t* destination = &bmp[54 + static_cast<size_t>(height - 1 - y) * row_stride];
        for (int x = 0; x < width; x++)
        {
            destination[x * 3] = source[x * 4];
            destination[x * 3 + 1] = source[x * 4 + 1];
            destination[x * 3 + 2] = source[x * 4 + 2];
        }
    }
    handle->context->Unmap(handle->dump_staging.Get(), 0);
    handle->dumped = true;
    WCHAR temp[MAX_PATH] = {};
    GetTempPathW(MAX_PATH, temp);
    const std::wstring path = std::wstring(temp) + L"orchard-native-windows-frame.bmp";
    std::ofstream file(path, std::ios::binary);
    if (file)
    {
        file.write(reinterpret_cast<const char*>(bmp.data()),
                   static_cast<std::streamsize>(bmp.size()));
        Log("frame dump written: %ls", path.c_str());
    }
    else
    {
        Log("frame dump write failed");
    }
}

bool RenderTexture(Handle* handle, const StreamConfig& config, ID3D11Texture2D* texture,
                   UINT subresource)
{
    if (!CreateSwapchain(handle) || !CreateVideoProcessor(handle, config))
    {
        return false;
    }
    ComPtr<ID3D11Texture2D> backbuffer;
    CHECK_HR(handle->swapchain->GetBuffer(0, IID_PPV_ARGS(&backbuffer)));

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
    if (FAILED(hr))
    {
        Log("VideoProcessorBlt failed: 0x%08lx", static_cast<unsigned long>(hr));
        return false;
    }
    SaveBackbuffer(handle, backbuffer.Get());
    // Present without waiting for vsync. A fullscreen/exclusive game or a
    // minimized overlay can block Present(1, 0) indefinitely; in that case the
    // decode thread would stop advancing. DO_NOT_WAIT returns immediately; an
    // occluded swapchain is reported and the frame is skipped, but decoding
    // continues so playback resumes as soon as the overlay is visible.
    hr = handle->swapchain->Present(1, DXGI_PRESENT_DO_NOT_WAIT);
    if (hr == DXGI_STATUS_OCCLUDED || hr == DXGI_ERROR_WAS_STILL_DRAWING)
    {
        // No room in the present queue (or the window is occluded). Drop this
        // presentation but keep the decoder moving.
        handle->skipped.fetch_add(1);
        return true;
    }
    if (FAILED(hr))
    {
        Log("Present failed: 0x%08lx", static_cast<unsigned long>(hr));
        return false;
    }
    handle->presented.fetch_add(1);
    return true;
}

// Releases whatever ProcessOutput handed back, on every exit path including
// MF_E_TRANSFORM_STREAM_CHANGE and errors. pSample may be decoder-provided
// (MFT_OUTPUT_STREAM_PROVIDES_SAMPLES) and pEvents may be set independently.
class OutputBufferGuard
{
  public:
    explicit OutputBufferGuard(MFT_OUTPUT_DATA_BUFFER& buffer) : buffer_(buffer) {}
    ~OutputBufferGuard()
    {
        Reset();
    }
    OutputBufferGuard(const OutputBufferGuard&) = delete;
    OutputBufferGuard& operator=(const OutputBufferGuard&) = delete;

    // Adopt through ComPtr so ownership is visible and no raw Release() is
    // needed anywhere in this file.
    void Reset()
    {
        ComPtr<IMFSample> sample;
        sample.Attach(buffer_.pSample);
        buffer_.pSample = nullptr;
        ComPtr<IMFCollection> events;
        events.Attach(buffer_.pEvents);
        buffer_.pEvents = nullptr;
    }

  private:
    MFT_OUTPUT_DATA_BUFFER& buffer_;
};

void DrainOutputs(Handle* handle, StreamConfig* config)
{
    for (;;)
    {
        MFT_OUTPUT_STREAM_INFO info = {};
        if (FAILED(handle->decoder->GetOutputStreamInfo(0, &info)))
        {
            return;
        }
        MFT_OUTPUT_DATA_BUFFER output = {};
        output.dwStreamID = 0;
        OutputBufferGuard guard(output);
        DWORD status = 0;
        HRESULT hr = handle->decoder->ProcessOutput(0, 1, &output, &status);
        if (hr == MF_E_TRANSFORM_NEED_MORE_INPUT)
        {
            return;
        }
        if (hr == MF_E_TRANSFORM_STREAM_CHANGE)
        {
            Log("decoder requested an output type change");
            if (!ConfigureOutputType(handle, config))
            {
                handle->failures.fetch_add(1);
                handle->needs_keyframe.store(1);
                ResetDecoder(handle);
                return;
            }
            continue;
        }
        if (FAILED(hr))
        {
            handle->failures.fetch_add(1);
            handle->needs_keyframe.store(1);
            Log("ProcessOutput failed: 0x%08lx", static_cast<unsigned long>(hr));
            ResetDecoder(handle);
            return;
        }
        if (output.pSample != nullptr)
        {
            ComPtr<IMFMediaBuffer> buffer;
            if (SUCCEEDED(output.pSample->GetBufferByIndex(0, &buffer)))
            {
                ComPtr<IMFDXGIBuffer> dxgi_buffer;
                ComPtr<ID3D11Texture2D> texture;
                UINT subresource = 0;
                if (SUCCEEDED(buffer.As(&dxgi_buffer)) &&
                    SUCCEEDED(dxgi_buffer->GetResource(IID_PPV_ARGS(&texture))) &&
                    SUCCEEDED(dxgi_buffer->GetSubresourceIndex(&subresource)) && texture)
                {
                    handle->decoded.fetch_add(1);
                    if (RenderTexture(handle, *config, texture.Get(), subresource))
                    {
                        LONGLONG sample_time = 0;
                        if (SUCCEEDED(output.pSample->GetSampleTime(&sample_time)) &&
                            sample_time >= 0)
                        {
                            const auto pts_us = static_cast<uint64_t>(sample_time / 10);
                            handle->last_presented_pts.store(pts_us);
                            if (g_present_fn != nullptr)
                            {
                                g_present_fn(pts_us);
                            }
                        }
                    }
                }
                else
                {
                    handle->failures.fetch_add(1);
                    Log("decoded buffer is not a D3D11 texture");
                }
            }
        }
        // `guard` releases pSample/pEvents when this iteration ends.
    }
}

bool DecodeFrame(Handle* handle, StreamConfig* config, const Frame& frame)
{
    // Defence in depth: push() already bounded the length, but the decoder
    // entry must not truncate size_t to DWORD or overflow the 100-ns PTS.
    if (!FrameLengthAllowed(frame.data.size()))
    {
        handle->failures.fetch_add(1);
        Log("rejecting frame of %zu bytes", frame.data.size());
        return false;
    }
    LONGLONG sample_time = 0;
    if (!PtsUsToHundredNs(frame.pts_us, &sample_time))
    {
        handle->failures.fetch_add(1);
        Log("rejecting frame with out-of-range pts %llu",
            static_cast<unsigned long long>(frame.pts_us));
        return false;
    }
    if (!EnsureDecoder(handle, config))
    {
        return false;
    }
    ComPtr<IMFSample> sample;
    CHECK_HR(MFCreateSample(&sample));
    ComPtr<IMFMediaBuffer> buffer;
    CHECK_HR(MFCreateMemoryBuffer(static_cast<DWORD>(frame.data.size()), &buffer));
    BYTE* destination = nullptr;
    CHECK_HR(buffer->Lock(&destination, nullptr, nullptr));
    memcpy(destination, frame.data.data(), frame.data.size());
    buffer->Unlock();
    buffer->SetCurrentLength(static_cast<DWORD>(frame.data.size()));
    sample->AddBuffer(buffer.Get());
    sample->SetSampleTime(sample_time);
    const int fps = std::clamp(config->fps, 1, kMaxFps);
    sample->SetSampleDuration(10'000'000 / fps);

    HRESULT hr = handle->decoder->ProcessInput(0, sample.Get(), 0);
    if (hr == MF_E_NOTACCEPTING)
    {
        DrainOutputs(handle, config);
        hr = handle->decoder->ProcessInput(0, sample.Get(), 0);
    }
    if (FAILED(hr))
    {
        handle->failures.fetch_add(1);
        handle->needs_keyframe.store(1);
        Log("ProcessInput failed: 0x%08lx", static_cast<unsigned long>(hr));
        ResetDecoder(handle);
        return false;
    }
    DrainOutputs(handle, config);
    return true;
}

void RenderLoop(Handle* handle)
{
    ComScope com(COINIT_MULTITHREADED);
    if (!com.ok())
    {
        Log("CoInitializeEx failed: 0x%08lx", static_cast<unsigned long>(com.result()));
        handle->status.store(2);
        return;
    }
    if (!CreateDevice(handle))
    {
        handle->status.store(2);
        return;
    }
    handle->status.store(1);
    auto last_log = std::chrono::steady_clock::now();
    uint64_t active_generation = 0;
    StreamConfig active = handle->config.Snapshot(&active_generation);
    while (!handle->stop.load())
    {
        Frame frame;
        bool have_frame = false;
        bool reset_decoder = false;
        {
            std::unique_lock<std::mutex> lock(handle->mutex);
            handle->condition.wait_for(lock, std::chrono::milliseconds(50),
                                       [handle]
                                       {
                                           return handle->stop.load() || !handle->queue.empty() ||
                                                  handle->reset_requested.load();
                                       });
            if (handle->stop.load())
            {
                break;
            }
            if (handle->reset_requested.exchange(false))
            {
                reset_decoder = true;
                handle->queue.clear();
                handle->needs_keyframe.store(1);
            }
            if (!handle->queue.empty())
            {
                frame = std::move(handle->queue.front());
                handle->queue.pop_front();
                have_frame = true;
            }
        }
        if (reset_decoder)
        {
            ResetDecoder(handle);
        }

        // Pick up configure()/decoded-size changes as one consistent snapshot.
        // If the size changed, drop the cached video processor: it is bound to
        // the input and output dimensions it was created with.
        uint64_t generation = 0;
        const StreamConfig published = handle->config.Snapshot(&generation);
        if (generation != active_generation)
        {
            active = published;
            active_generation = generation;
            handle->processor.Reset();
            handle->processor_enum.Reset();
            handle->processor_input_width = 0;
            handle->processor_input_height = 0;
            handle->processor_output_width = 0;
            handle->processor_output_height = 0;
        }

        if (have_frame)
        {
            const bool decoded_ok = DecodeFrame(handle, &active, frame);
            if (decoded_ok && frame.keyframe)
            {
                // A successfully decoded IDR satisfies the keyframe request.
                // Without this, one decoder failure makes the client drop every
                // delta and decode only the next periodic keyframe forever.
                handle->needs_keyframe.store(0);
            }
            if (handle->needs_keyframe.load())
            {
                // Drop queued deltas until the next IDR; a decoder reset
                // otherwise processes unreferenced frames and produces garbage.
                std::lock_guard<std::mutex> lock(handle->mutex);
                while (!handle->queue.empty() && !handle->queue.front().keyframe)
                {
                    handle->queue.pop_front();
                }
            }
        }
        const auto now = std::chrono::steady_clock::now();
        if (now - last_log >= std::chrono::seconds(2))
        {
            size_t queue_depth = 0;
            {
                std::lock_guard<std::mutex> lock(handle->mutex);
                queue_depth = handle->queue.size();
            }
            Log("frames=%llu decoded=%llu presented=%llu skipped=%llu failures=%llu status=%d "
                "queue=%zu",
                static_cast<unsigned long long>(handle->frames.load()),
                static_cast<unsigned long long>(handle->decoded.load()),
                static_cast<unsigned long long>(handle->presented.load()),
                static_cast<unsigned long long>(handle->skipped.load()),
                static_cast<unsigned long long>(handle->failures.load()), handle->status.load(),
                queue_depth);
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
}

} // namespace

extern "C"
{

    void orchard_native_video_win_set_log_fn(void (*function)(const char*))
    {
        g_log_fn = function;
    }

    void orchard_native_video_win_set_input_callback(void (*function)(int kind, int x, int y,
                                                                      int buttons, int wheel))
    {
        g_input_fn = function;
    }

    void orchard_native_video_win_set_key_callback(void (*function)(int down, unsigned int keysym))
    {
        g_key_fn = function;
    }

    void orchard_native_video_win_set_relative_callback(void (*function)())
    {
        g_relative_release_fn = function;
    }

    void orchard_native_video_win_set_present_callback(void (*function)(uint64_t pts_us))
    {
        g_present_fn = function;
    }

    void orchard_native_video_win_set_relative(void* pointer, int enabled)
    {
        auto* handle = static_cast<Handle*>(pointer);
        if (handle == nullptr || handle->child == nullptr)
        {
            return;
        }
        PostMessageW(handle->child, kRelativeMessage, enabled != 0 ? 1 : 0, 0);
    }

    void* orchard_native_video_win_create(void* parent_window, int x, int y, int width, int height,
                                          int codec, int stream_width, int stream_height, int fps)
    {
        if (parent_window == nullptr)
        {
            return nullptr;
        }
        EnsureWindowClass();
        // unique_ptr keeps every partial-init exit path (MF start, window
        // creation, thread creation) releasing what was already acquired.
        auto handle = std::make_unique<Handle>();
        handle->parent = static_cast<HWND>(parent_window);
        handle->config.Publish(CreateConfig(codec, stream_width, stream_height, fps));
        const int origin_x = ClampWindowOrigin(x);
        const int origin_y = ClampWindowOrigin(y);
        const int window_width = ClampWindowExtent(width);
        const int window_height = ClampWindowExtent(height);
        WCHAR dump_value[8] = {};
        handle->dump_requested =
            GetEnvironmentVariableW(L"ORCHARD_NATIVE_WIN_DUMP", dump_value, 8) > 0;

        // The JS rect is relative to the webview's client area. The native child is
        // parented to the top-level window, so account for the WebView2 child's
        // offset inside that window (frame/title bar included).
        HWND webview = FindWebview(handle->parent);
        handle->webview = webview;
        POINT origin = {0, 0};
        if (webview != nullptr)
        {
            ClientToScreen(webview, &origin);
        }
        handle->offset_x = origin.x;
        handle->offset_y = origin.y;
        Log("webview screen origin %d,%d", handle->offset_x, handle->offset_y);

        if (!handle->media_foundation.Start())
        {
            Log("MFStartup failed");
        }

        handle->child = CreateWindowExW(WS_EX_TOOLWINDOW, kClassName, L"", WS_POPUP | WS_VISIBLE,
                                        handle->offset_x + origin_x, handle->offset_y + origin_y,
                                        window_width, window_height, handle->parent, nullptr,
                                        GetModuleHandleW(nullptr), nullptr);
        if (handle->child == nullptr)
        {
            Log("CreateWindowExW failed: %lu", GetLastError());
            return nullptr;
        }
        SetWindowLongPtrW(handle->child, GWLP_USERDATA, reinterpret_cast<LONG_PTR>(handle.get()));
        SetWindowDisplayAffinity(handle->child, 0x11);
        SetWindowPos(handle->child, HWND_TOP, handle->offset_x + origin_x,
                     handle->offset_y + origin_y, window_width, window_height,
                     SWP_NOACTIVATE | SWP_SHOWWINDOW);
        const StreamConfig config = handle->config.Snapshot();
        Log("native windows surface %dx%d at %d,%d (codec=%d %dx%d@%d)", window_width,
            window_height, origin_x, origin_y, config.codec, config.stream_width,
            config.stream_height, config.fps);

        handle->thread = std::thread(RenderLoop, handle.get());
        return handle.release();
    }

    void orchard_native_video_win_destroy(void* pointer)
    {
        auto* handle = static_cast<Handle*>(pointer);
        if (handle == nullptr)
        {
            return;
        }
        if (handle->child != nullptr)
        {
            PostMessageW(handle->child, kRelativeMessage, 0, 0);
        }
        handle->stop.store(true);
        handle->condition.notify_all();
        if (handle->thread.joinable())
        {
            handle->thread.join();
        }
        if (handle->child != nullptr)
        {
            // DestroyWindow is only legal on the thread that created the window.
            // SendMessage runs the window proc there and blocks until it returns,
            // so no window message can touch the Handle after we free it.
            SendMessageW(handle->child, kDestroyMessage, 0, 0);
            handle->child = nullptr;
        }
        // The MediaFoundationScope member shuts Media Foundation down after every
        // COM pointer above has been released.
        delete handle;
    }

    void orchard_native_video_win_set_frame(void* pointer, int x, int y, int width, int height)
    {
        auto* handle = static_cast<Handle*>(pointer);
        if (handle == nullptr || handle->child == nullptr)
        {
            return;
        }
        POINT origin = {0, 0};
        if (handle->webview != nullptr)
        {
            ClientToScreen(handle->webview, &origin);
            handle->offset_x = origin.x;
            handle->offset_y = origin.y;
        }
        const int origin_x = ClampWindowOrigin(x);
        const int origin_y = ClampWindowOrigin(y);
        SetWindowPos(handle->child, HWND_TOP, handle->offset_x + origin_x,
                     handle->offset_y + origin_y, ClampWindowExtent(width),
                     ClampWindowExtent(height), SWP_NOACTIVATE | SWP_SHOWWINDOW);
    }

    void orchard_native_video_win_set_visible(void* pointer, int visible)
    {
        auto* handle = static_cast<Handle*>(pointer);
        if (handle == nullptr || handle->child == nullptr)
        {
            return;
        }
        if (!visible)
        {
            PostMessageW(handle->child, kRelativeMessage, 0, 0);
        }
        ShowWindow(handle->child, visible ? SW_SHOWNOACTIVATE : SW_HIDE);
    }

    void orchard_native_video_win_configure(void* pointer, int codec, int stream_width,
                                            int stream_height, int fps)
    {
        auto* handle = static_cast<Handle*>(pointer);
        if (handle == nullptr)
        {
            return;
        }
        // One publish for the whole config: the render loop and the window proc
        // either see the old config or the new one, never a mix.
        handle->config.Publish(
            Reconfigure(handle->config.Snapshot(), codec, stream_width, stream_height, fps));
        handle->reset_requested.store(true);
        handle->condition.notify_all();
    }

    void orchard_native_video_win_reset(void* pointer)
    {
        auto* handle = static_cast<Handle*>(pointer);
        if (handle == nullptr)
        {
            return;
        }
        handle->reset_requested.store(true);
        handle->condition.notify_all();
    }

    void orchard_native_video_win_push(void* pointer, const uint8_t* bytes, size_t length,
                                       uint64_t pts_us, int keyframe)
    {
        auto* handle = static_cast<Handle*>(pointer);
        if (handle == nullptr || bytes == nullptr)
        {
            return;
        }
        // Validate everything that will be narrowed or multiplied before copying
        // or allocating. A rejected frame drops the stream into "needs keyframe".
        if (!FrameLengthAllowed(length))
        {
            handle->failures.fetch_add(1);
            handle->needs_keyframe.store(1);
            Log("rejecting pushed frame of %zu bytes", length);
            return;
        }
        std::int64_t sample_time = 0;
        if (!PtsUsToHundredNs(pts_us, &sample_time))
        {
            handle->failures.fetch_add(1);
            handle->needs_keyframe.store(1);
            Log("rejecting pushed frame with out-of-range pts %llu",
                static_cast<unsigned long long>(pts_us));
            return;
        }
        const std::span<const uint8_t> payload(bytes, length);
        Frame frame;
        frame.data.assign(payload.begin(), payload.end());
        frame.pts_us = pts_us;
        frame.keyframe = keyframe != 0;
        {
            std::lock_guard<std::mutex> lock(handle->mutex);
            // Bounded queue policy: if the render loop is behind, drop the oldest
            // frame (which may be a delta) and ask for a keyframe rather than
            // growing without bound or blocking the capture/network task.
            if (handle->queue.size() >= kMaxQueuedFrames)
            {
                handle->queue.pop_front();
                handle->failures.fetch_add(1);
                handle->needs_keyframe.store(1);
            }
            handle->queue.push_back(std::move(frame));
        }
        handle->frames.fetch_add(1);
        handle->condition.notify_all();
    }

    void orchard_native_video_win_stats(void* pointer, uint64_t* frames, uint64_t* decoded,
                                        uint64_t* presented, uint64_t* failures, int* status,
                                        int* needs_keyframe)
    {
        auto* handle = static_cast<Handle*>(pointer);
        if (handle == nullptr)
        {
            if (frames)
            {
                *frames = 0;
            }
            if (decoded)
            {
                *decoded = 0;
            }
            if (presented)
            {
                *presented = 0;
            }
            if (failures)
            {
                *failures = 0;
            }
            if (status)
            {
                *status = 0;
            }
            if (needs_keyframe)
            {
                *needs_keyframe = 0;
            }
            return;
        }
        if (frames)
        {
            *frames = handle->frames.load();
        }
        if (decoded)
        {
            *decoded = handle->decoded.load();
        }
        if (presented)
        {
            *presented = handle->presented.load();
        }
        if (failures)
        {
            *failures = handle->failures.load();
        }
        if (status)
        {
            *status = handle->status.load();
        }
        if (needs_keyframe)
        {
            *needs_keyframe = handle->needs_keyframe.load();
        }
    }

} // extern "C"
