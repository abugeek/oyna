/*++

    Oyna virtual display driver: the IddCx side of Phase 3 plan 11.

    The driver creates one monitor shaped like the viewer. It does not deliver
    frames: Desktop Duplication and Windows.Graphics.Capture read the virtual
    output like any other display, which keeps the existing zero-copy
    capture -> NVENC path untouched. The swap-chain thread below therefore
    borrows each surface and gives it straight back.

    The host drives the monitor through the IOCTLs in oyna_idd.h.

Environment:

    User Mode, UMDF 2

--*/

#pragma once

#define NOMINMAX

#include <windows.h>
#include <wudfwdm.h>
#include <wdf.h>
#include <iddcx.h>

#include <dxgi1_5.h>
#include <d3d11_2.h>

#include "oyna_idd.h"
#include "Edid.h"

/*  The most modes the driver advertises for one monitor: the requested mode, a
    60 Hz variant of the same size, and two fallbacks.  */
#define OYNA_MAX_MODES 4

/*  The largest display pipeline rate the adapter claims, in the driver's own
    units. It only has to exceed the sum of the modes' RequiredBandwidth, which
    is the pixel rate, so 2^62 leaves room for any mode a viewer can ask for.  */
#define OYNA_MAX_PIPELINE_RATE (1ULL << 62)

/*  A stable container id, so Windows treats a reconnect as the same monitor
    rather than a new one that lands somewhere else in the topology.  */
/*  {7C1F5A62-3E48-4B9D-9A17-2C6E8D4B0F53}  */
#define OYNA_MONITOR_CONTAINER_ID \
    { 0x7c1f5a62, 0x3e48, 0x4b9d, { 0x9a, 0x17, 0x2c, 0x6e, 0x8d, 0x4b, 0x0f, 0x53 } }

/*  Older SDKs predate the indirect-display output technology.  */
#ifndef DISPLAYCONFIG_OUTPUT_TECHNOLOGY_INDIRECT_WIRED
#define DISPLAYCONFIG_OUTPUT_TECHNOLOGY_INDIRECT_WIRED \
    ((DISPLAYCONFIG_VIDEO_OUTPUT_TECHNOLOGY)0x80000010)
#endif

typedef struct _OYNA_MODE {
    UINT32 Width;
    UINT32 Height;
    UINT32 RefreshMilliHz;
} OYNA_MODE;

/*  One swap-chain drain thread. Owned by the device context, created on
    assign and joined on unassign.  */
typedef struct _OYNA_SWAPCHAIN_THREAD {
    IDDCX_SWAPCHAIN SwapChain;
    LUID RenderAdapterLuid;
    /*  Signalled by the OS when a new desktop image is ready. Owned by IddCx.  */
    HANDLE FrameEvent;
    HANDLE StopEvent;
    HANDLE Thread;
} OYNA_SWAPCHAIN_THREAD, *POYNA_SWAPCHAIN_THREAD;

typedef struct _OYNA_DEVICE_CONTEXT {
    WDFDEVICE Device;
    IDDCX_ADAPTER Adapter;
    BOOLEAN AdapterReady;

    /*  Guards the monitor fields. Never held across an IddCx call: the OS may
        call back into this driver from inside one.  */
    WDFWAITLOCK MonitorLock;
    BOOLEAN MonitorRequested;
    BOOLEAN MonitorPresent;
    IDDCX_MONITOR Monitor;
    OYNA_MODE Mode;
    UINT32 Flags;
    UINT32 Serial;
    UINT32 Arrivals;
    /*  The EDID last handed to IddCxMonitorCreate. Kept so the OS can be given
        a stable pointer and so a description can be recognised as ours.  */
    UCHAR Edid[OYNA_EDID_SIZE];
    BOOLEAN EdidValid;
    UINT32 ModeCount;
    OYNA_MODE Modes[OYNA_MAX_MODES];

    /*  Guards the swap-chain fields. Held across the thread join, which is safe
        because the thread never takes it.  */
    WDFWAITLOCK SwapChainLock;
    POYNA_SWAPCHAIN_THREAD SwapChainThread;
} OYNA_DEVICE_CONTEXT, *POYNA_DEVICE_CONTEXT;

/*  WDF object contexts hold a pointer rather than the state itself, because the
    adapter object gets its own context and must see the same state as the
    device object.  */
typedef struct _OYNA_DEVICE_CONTEXT_WRAPPER {
    POYNA_DEVICE_CONTEXT Context;
} OYNA_DEVICE_CONTEXT_WRAPPER, *POYNA_DEVICE_CONTEXT_WRAPPER;

WDF_DECLARE_CONTEXT_TYPE(OYNA_DEVICE_CONTEXT_WRAPPER);

typedef struct _OYNA_MONITOR_CONTEXT_WRAPPER {
    POYNA_DEVICE_CONTEXT Context;
} OYNA_MONITOR_CONTEXT_WRAPPER, *POYNA_MONITOR_CONTEXT_WRAPPER;

WDF_DECLARE_CONTEXT_TYPE(OYNA_MONITOR_CONTEXT_WRAPPER);

/*  The device or adapter object's state.  */
static inline POYNA_DEVICE_CONTEXT OynaContextOf(_In_ WDFOBJECT Object)
{
    POYNA_DEVICE_CONTEXT_WRAPPER wrapper = WdfObjectGet_OYNA_DEVICE_CONTEXT_WRAPPER(Object);
    return wrapper != nullptr ? wrapper->Context : nullptr;
}

/*  The state behind a monitor object.  */
static inline POYNA_DEVICE_CONTEXT OynaMonitorContextOf(_In_ IDDCX_MONITOR Monitor)
{
    POYNA_MONITOR_CONTEXT_WRAPPER wrapper = WdfObjectGet_OYNA_MONITOR_CONTEXT_WRAPPER(Monitor);
    return wrapper != nullptr ? wrapper->Context : nullptr;
}

/*  The one device this driver creates. EvtIddCxParseMonitorDescription is a
    device-level callback with no handle to the device, so it reads this.  */
extern POYNA_DEVICE_CONTEXT g_OynaDeviceContext;

/*  Driver.cpp  */
NTSTATUS OynaMonitorApply(_In_ POYNA_DEVICE_CONTEXT Context,
                          _In_ const OYNA_MODE *Mode,
                          _In_ UINT32 Flags,
                          _In_ UINT32 Serial);
NTSTATUS OynaMonitorUpdateModes(_In_ POYNA_DEVICE_CONTEXT Context, _In_ const OYNA_MODE *Mode);
void OynaMonitorRemove(_In_ POYNA_DEVICE_CONTEXT Context);
NTSTATUS OynaMonitorCreate(_In_ POYNA_DEVICE_CONTEXT Context);

/*  Monitor.cpp  */
EVT_IDD_CX_PARSE_MONITOR_DESCRIPTION OynaParseMonitorDescription;
EVT_IDD_CX_MONITOR_GET_DEFAULT_DESCRIPTION_MODES OynaMonitorGetDefaultDescriptionModes;
EVT_IDD_CX_MONITOR_QUERY_TARGET_MODES OynaMonitorQueryTargetModes;
EVT_IDD_CX_MONITOR_ASSIGN_SWAPCHAIN OynaMonitorAssignSwapChain;
EVT_IDD_CX_MONITOR_UNASSIGN_SWAPCHAIN OynaMonitorUnassignSwapChain;

void OynaBuildModeList(_In_ POYNA_DEVICE_CONTEXT Context, _In_ const OYNA_MODE *Requested);
UINT32 OynaBuildTargetModes(_In_ POYNA_DEVICE_CONTEXT Context,
                            _Out_writes_(OYNA_MAX_MODES) IDDCX_TARGET_MODE *Modes);
void OynaSwapChainStop(_In_ POYNA_DEVICE_CONTEXT Context);
