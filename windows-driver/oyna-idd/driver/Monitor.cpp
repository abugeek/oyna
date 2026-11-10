/*++

    Monitor and swap-chain half of the Oyna virtual display driver.

    The driver advertises the modes the host asked for and drains the swap
    chain the OS hands it. It never reads a pixel: Desktop Duplication and
    Windows.Graphics.Capture see the virtual output directly, so the surface is
    borrowed and released in the same iteration.

--*/

#include "Driver.h"

#include <avrt.h>

#pragma region modes

/*  Fills one signal description. `MonitorMode` selects the monitor-mode form,
    where the OS requires a zero vSyncFreqDivider; a target mode requires a
    non-zero one.  */
static void OynaFillSignalInfo(_Out_ DISPLAYCONFIG_VIDEO_SIGNAL_INFO *Info,
                               _In_ const OYNA_MODE *Mode,
                               _In_ BOOLEAN MonitorMode)
{
    const UINT32 hz = Mode->RefreshMilliHz / 1000;

    Info->activeSize.cx = Mode->Width;
    Info->activeSize.cy = Mode->Height;
    Info->totalSize.cx = Mode->Width;
    Info->totalSize.cy = Mode->Height;
    Info->AdditionalSignalInfo.vSyncFreqDivider = MonitorMode ? 0 : 1;
    Info->AdditionalSignalInfo.videoStandard = 255;
    /*  Millihertz, so 59.94 Hz stays 59.94 Hz instead of rounding to 60.  */
    Info->vSyncFreq.Numerator = Mode->RefreshMilliHz;
    Info->vSyncFreq.Denominator = 1000;
    Info->hSyncFreq.Numerator = (UINT32)((UINT64)Mode->RefreshMilliHz * Mode->Height / 1000);
    Info->hSyncFreq.Denominator = 1;
    Info->scanLineOrdering = DISPLAYCONFIG_SCANLINE_ORDERING_PROGRESSIVE;
    Info->pixelRate = (UINT64)Mode->Width * Mode->Height * hz;
}

static IDDCX_MONITOR_MODE OynaMonitorMode(_In_ const OYNA_MODE *Mode,
                                          _In_ IDDCX_MONITOR_MODE_ORIGIN Origin)
{
    IDDCX_MONITOR_MODE out = {};
    out.Size = sizeof(out);
    out.Origin = Origin;
    OynaFillSignalInfo(&out.MonitorVideoSignalInfo, Mode, TRUE);
    return out;
}

static IDDCX_TARGET_MODE OynaTargetMode(_In_ const OYNA_MODE *Mode)
{
    IDDCX_TARGET_MODE out = {};
    out.Size = sizeof(out);
    OynaFillSignalInfo(&out.TargetVideoSignalInfo.targetVideoSignalInfo, Mode, FALSE);
    out.RequiredBandwidth = out.TargetVideoSignalInfo.targetVideoSignalInfo.pixelRate;
    return out;
}

static void OynaAppendMode(_Inout_ POYNA_DEVICE_CONTEXT Context, _In_ const OYNA_MODE *Mode)
{
    if (Context->ModeCount >= OYNA_MAX_MODES) {
        return;
    }
    for (UINT32 index = 0; index < Context->ModeCount; index++) {
        const OYNA_MODE *existing = &Context->Modes[index];
        if (existing->Width == Mode->Width && existing->Height == Mode->Height &&
            existing->RefreshMilliHz == Mode->RefreshMilliHz) {
            return;
        }
    }
    Context->Modes[Context->ModeCount++] = *Mode;
}

void OynaBuildModeList(_In_ POYNA_DEVICE_CONTEXT Context, _In_ const OYNA_MODE *Requested)
{
    Context->ModeCount = 0;

    /*  The requested mode is first, so it is the preferred one.  */
    OynaAppendMode(Context, Requested);

    /*  The same size at 60 Hz, so a viewer that cannot hold the requested rate
        still gets its own resolution rather than a scaled one.  */
    OYNA_MODE sixty = *Requested;
    sixty.RefreshMilliHz = 60000;
    OynaAppendMode(Context, &sixty);

    const OYNA_MODE hd = {1920, 1080, 60000};
    OynaAppendMode(Context, &hd);

    const OYNA_MODE sd = {1280, 720, 60000};
    OynaAppendMode(Context, &sd);
}

UINT32 OynaBuildTargetModes(_In_ POYNA_DEVICE_CONTEXT Context,
                            _Out_writes_(OYNA_MAX_MODES) IDDCX_TARGET_MODE *Modes)
{
    for (UINT32 index = 0; index < Context->ModeCount; index++) {
        Modes[index] = OynaTargetMode(&Context->Modes[index]);
    }
    return Context->ModeCount;
}

#pragma endregion

#pragma region monitor callbacks

_Use_decl_annotations_
NTSTATUS OynaParseMonitorDescription(const IDARG_IN_PARSEMONITORDESCRIPTION *pInArgs,
                                     IDARG_OUT_PARSEMONITORDESCRIPTION *pOutArgs)
{
    POYNA_DEVICE_CONTEXT context = g_OynaDeviceContext;
    if (context == nullptr) {
        return STATUS_INVALID_DEVICE_STATE;
    }

    /*  Only the description this driver handed to IddCxMonitorCreate is ours.
        Anything else belongs to a monitor this adapter does not have.  */
    if (!context->EdidValid || pInArgs->MonitorDescription.DataSize != OYNA_EDID_SIZE ||
        pInArgs->MonitorDescription.pData == nullptr ||
        RtlCompareMemory(pInArgs->MonitorDescription.pData, context->Edid, OYNA_EDID_SIZE) !=
            OYNA_EDID_SIZE) {
        return STATUS_INVALID_PARAMETER;
    }

    WdfWaitLockAcquire(context->MonitorLock, nullptr);
    const UINT32 count = context->ModeCount;
    OYNA_MODE modes[OYNA_MAX_MODES];
    RtlCopyMemory(modes, context->Modes, sizeof(modes));
    WdfWaitLockRelease(context->MonitorLock);

    pOutArgs->MonitorModeBufferOutputCount = count;
    pOutArgs->PreferredMonitorModeIdx = 0;

    if (pInArgs->MonitorModeBufferInputCount == 0) {
        return STATUS_SUCCESS;
    }
    if (pInArgs->MonitorModeBufferInputCount < count) {
        return STATUS_BUFFER_TOO_SMALL;
    }

    for (UINT32 index = 0; index < count; index++) {
        pInArgs->pMonitorModes[index] =
            OynaMonitorMode(&modes[index], IDDCX_MONITOR_MODE_ORIGIN_MONITORDESCRIPTOR);
    }

    return STATUS_SUCCESS;
}

_Use_decl_annotations_
NTSTATUS OynaMonitorGetDefaultDescriptionModes(
    IDDCX_MONITOR MonitorObject,
    const IDARG_IN_GETDEFAULTDESCRIPTIONMODES *pInArgs,
    IDARG_OUT_GETDEFAULTDESCRIPTIONMODES *pOutArgs)
{
    POYNA_DEVICE_CONTEXT context = OynaMonitorContextOf(MonitorObject);
    if (context == nullptr) {
        return STATUS_INVALID_DEVICE_STATE;
    }

    /*  Only reached for a monitor with no description, which this driver never
        creates. The requested mode is still the right answer.  */
    WdfWaitLockAcquire(context->MonitorLock, nullptr);
    const UINT32 count = context->ModeCount;
    OYNA_MODE modes[OYNA_MAX_MODES];
    RtlCopyMemory(modes, context->Modes, sizeof(modes));
    WdfWaitLockRelease(context->MonitorLock);

    pOutArgs->DefaultMonitorModeBufferOutputCount = count;
    pOutArgs->PreferredMonitorModeIdx = 0;

    if (pInArgs->DefaultMonitorModeBufferInputCount == 0) {
        return STATUS_SUCCESS;
    }
    if (pInArgs->DefaultMonitorModeBufferInputCount < count) {
        return STATUS_BUFFER_TOO_SMALL;
    }

    for (UINT32 index = 0; index < count; index++) {
        pInArgs->pDefaultMonitorModes[index] =
            OynaMonitorMode(&modes[index], IDDCX_MONITOR_MODE_ORIGIN_DRIVER);
    }

    return STATUS_SUCCESS;
}

_Use_decl_annotations_
NTSTATUS OynaMonitorQueryTargetModes(IDDCX_MONITOR MonitorObject,
                                     const IDARG_IN_QUERYTARGETMODES *pInArgs,
                                     IDARG_OUT_QUERYTARGETMODES *pOutArgs)
{
    POYNA_DEVICE_CONTEXT context = OynaMonitorContextOf(MonitorObject);
    if (context == nullptr) {
        return STATUS_INVALID_DEVICE_STATE;
    }

    WdfWaitLockAcquire(context->MonitorLock, nullptr);
    IDDCX_TARGET_MODE targets[OYNA_MAX_MODES];
    const UINT32 count = OynaBuildTargetModes(context, targets);
    WdfWaitLockRelease(context->MonitorLock);

    pOutArgs->TargetModeBufferOutputCount = count;

    if (pInArgs->TargetModeBufferInputCount == 0) {
        return STATUS_SUCCESS;
    }
    if (pInArgs->TargetModeBufferInputCount < count) {
        return STATUS_BUFFER_TOO_SMALL;
    }

    RtlCopyMemory(pInArgs->pTargetModes, targets, count * sizeof(targets[0]));
    return STATUS_SUCCESS;
}

#pragma endregion

#pragma region swap chain

/*  Creates the D3D device the swap chain hands surfaces to. The render adapter
    is the one the desktop was drawn on, which is not necessarily ours.  */
static HRESULT OynaCreateRenderDevice(_In_ LUID RenderAdapterLuid,
                                      _Outptr_ IDXGIDevice **DxgiDevice)
{
    *DxgiDevice = nullptr;

    IDXGIFactory5 *factory = nullptr;
    IDXGIAdapter1 *adapter = nullptr;
    ID3D11Device *device = nullptr;
    ID3D11DeviceContext *deviceContext = nullptr;

    HRESULT hr = CreateDXGIFactory2(0, IID_PPV_ARGS(&factory));
    if (SUCCEEDED(hr)) {
        hr = factory->EnumAdapterByLuid(RenderAdapterLuid, IID_PPV_ARGS(&adapter));
    }
    if (SUCCEEDED(hr)) {
        /*  BGRA support is required by the WHQL test suite.  */
        hr = D3D11CreateDevice(adapter, D3D_DRIVER_TYPE_UNKNOWN, nullptr,
                               D3D11_CREATE_DEVICE_BGRA_SUPPORT, nullptr, 0, D3D11_SDK_VERSION,
                               &device, nullptr, &deviceContext);
    }
    if (SUCCEEDED(hr)) {
        hr = device->QueryInterface(IID_PPV_ARGS(DxgiDevice));
    }

    if (deviceContext != nullptr) {
        deviceContext->Release();
    }
    if (device != nullptr) {
        device->Release();
    }
    if (adapter != nullptr) {
        adapter->Release();
    }
    if (factory != nullptr) {
        factory->Release();
    }

    return hr;
}

static void OynaSwapChainRun(_In_ POYNA_SWAPCHAIN_THREAD Thread)
{
    IDXGIDevice *dxgiDevice = nullptr;
    HRESULT hr = OynaCreateRenderDevice(Thread->RenderAdapterLuid, &dxgiDevice);

    if (SUCCEEDED(hr)) {
        IDARG_IN_SWAPCHAINSETDEVICE setDevice = {};
        setDevice.pDevice = dxgiDevice;
        hr = IddCxSwapChainSetDevice(Thread->SwapChain, &setDevice);
    }

    while (SUCCEEDED(hr)) {
        IDARG_OUT_RELEASEANDACQUIREBUFFER buffer = {};
        hr = IddCxSwapChainReleaseAndAcquireBuffer(Thread->SwapChain, &buffer);

        if (hr == E_PENDING) {
            /*  No desktop update yet. Wait for one, or for the stop event.  */
            HANDLE handles[2] = {Thread->FrameEvent, Thread->StopEvent};
            const DWORD wait = WaitForMultipleObjects(2, handles, FALSE, 16);
            if (wait == WAIT_OBJECT_0 || wait == WAIT_TIMEOUT) {
                hr = S_OK;
                continue;
            }
            break;
        }

        if (FAILED(hr)) {
            break;
        }

        /*  The driver does not deliver frames, so the surface is only borrowed.
            Releasing it here keeps the swap chain from leaking surfaces.  */
        if (buffer.MetaData.pSurface != nullptr) {
            buffer.MetaData.pSurface->Release();
        }

        hr = IddCxSwapChainFinishedProcessingFrame(Thread->SwapChain);
    }

    if (dxgiDevice != nullptr) {
        dxgiDevice->Release();
    }

    /*  Deleting the swap-chain object tells the OS to build a new one, which is
        what it needs when the desktop is reconfigured.  */
    WdfObjectDelete((WDFOBJECT)Thread->SwapChain);
    Thread->SwapChain = nullptr;
}

static DWORD WINAPI OynaSwapChainThreadProc(_In_ LPVOID Argument)
{
    POYNA_SWAPCHAIN_THREAD thread = (POYNA_SWAPCHAIN_THREAD)Argument;

    /*  The multimedia class scheduler gives this thread priority under load,
        which is what keeps a 120 Hz desktop from stuttering.  */
    DWORD taskIndex = 0;
    HANDLE task = AvSetMmThreadCharacteristicsW(L"Distribution", &taskIndex);

    OynaSwapChainRun(thread);

    if (task != nullptr) {
        AvRevertMmThreadCharacteristics(task);
    }

    return 0;
}

void OynaSwapChainStop(_In_ POYNA_DEVICE_CONTEXT Context)
{
    WdfWaitLockAcquire(Context->SwapChainLock, nullptr);
    POYNA_SWAPCHAIN_THREAD thread = Context->SwapChainThread;
    Context->SwapChainThread = nullptr;
    WdfWaitLockRelease(Context->SwapChainLock);

    if (thread == nullptr) {
        return;
    }

    SetEvent(thread->StopEvent);
    WaitForSingleObject(thread->Thread, INFINITE);
    CloseHandle(thread->Thread);
    CloseHandle(thread->StopEvent);
    delete thread;
}

_Use_decl_annotations_
NTSTATUS OynaMonitorAssignSwapChain(IDDCX_MONITOR MonitorObject,
                                    const IDARG_IN_SETSWAPCHAIN *pInArgs)
{
    POYNA_DEVICE_CONTEXT context = OynaMonitorContextOf(MonitorObject);
    if (context == nullptr) {
        return STATUS_INVALID_DEVICE_STATE;
    }

    OynaSwapChainStop(context);

    POYNA_SWAPCHAIN_THREAD thread = new OYNA_SWAPCHAIN_THREAD();
    thread->SwapChain = pInArgs->hSwapChain;
    thread->RenderAdapterLuid = pInArgs->RenderAdapterLuid;
    thread->FrameEvent = pInArgs->hNextSurfaceAvailable;
    thread->StopEvent = CreateEventW(nullptr, FALSE, FALSE, nullptr);

    if (thread->StopEvent == nullptr) {
        delete thread;
        /*  Deleting the swap chain tells the OS to build a new one and try
            again, which is better than leaving it dangling.  */
        WdfObjectDelete((WDFOBJECT)pInArgs->hSwapChain);
        return STATUS_INSUFFICIENT_RESOURCES;
    }

    thread->Thread = CreateThread(nullptr, 0, OynaSwapChainThreadProc, thread, 0, nullptr);
    if (thread->Thread == nullptr) {
        CloseHandle(thread->StopEvent);
        delete thread;
        WdfObjectDelete((WDFOBJECT)pInArgs->hSwapChain);
        return STATUS_INSUFFICIENT_RESOURCES;
    }

    WdfWaitLockAcquire(context->SwapChainLock, nullptr);
    context->SwapChainThread = thread;
    WdfWaitLockRelease(context->SwapChainLock);

    return STATUS_SUCCESS;
}

_Use_decl_annotations_
NTSTATUS OynaMonitorUnassignSwapChain(IDDCX_MONITOR MonitorObject)
{
    POYNA_DEVICE_CONTEXT context = OynaMonitorContextOf(MonitorObject);
    if (context != nullptr) {
        OynaSwapChainStop(context);
    }
    return STATUS_SUCCESS;
}

#pragma endregion
