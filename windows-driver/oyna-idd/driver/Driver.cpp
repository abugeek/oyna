/*++

    Device, adapter and control-interface half of the Oyna virtual display
    driver. Monitor and swap-chain callbacks live in Monitor.cpp.

--*/

#include "Driver.h"

POYNA_DEVICE_CONTEXT g_OynaDeviceContext = nullptr;

extern "C" DRIVER_INITIALIZE DriverEntry;

EVT_WDF_DRIVER_DEVICE_ADD OynaDeviceAdd;
EVT_WDF_DEVICE_D0_ENTRY OynaDeviceD0Entry;
EVT_WDF_DEVICE_RELEASE_HARDWARE OynaDeviceReleaseHardware;

EVT_IDD_CX_ADAPTER_INIT_FINISHED OynaAdapterInitFinished;
EVT_IDD_CX_ADAPTER_COMMIT_MODES OynaAdapterCommitModes;
EVT_IDD_CX_DEVICE_IO_CONTROL OynaDeviceIoControl;

/*  The device interface the host opens.  */
static const GUID s_OynaInterfaceGuid = OYNA_IDD_INTERFACE_GUID;

#pragma region helpers

/*  Clamps a requested mode into what the driver and an EDID can express. A
    viewer slightly outside the range gets the nearest mode rather than no
    session.  */
static NTSTATUS OynaClampMode(_In_ UINT32 Width,
                              _In_ UINT32 Height,
                              _In_ UINT32 RefreshMilliHz,
                              _Out_ OYNA_MODE *Out)
{
    if (Width == 0 || Height == 0) {
        return STATUS_INVALID_PARAMETER;
    }

    Out->Width = Width < 320 ? 320 : (Width > OYNA_IDD_MAX_SIDE ? OYNA_IDD_MAX_SIDE : Width);
    Out->Height = Height < 200 ? 200 : (Height > OYNA_IDD_MAX_SIDE ? OYNA_IDD_MAX_SIDE : Height);
    Out->RefreshMilliHz = RefreshMilliHz < OYNA_IDD_MIN_REFRESH_MILLIHZ
                              ? OYNA_IDD_MIN_REFRESH_MILLIHZ
                              : (RefreshMilliHz > OYNA_IDD_MAX_REFRESH_MILLIHZ
                                     ? OYNA_IDD_MAX_REFRESH_MILLIHZ
                                     : RefreshMilliHz);
    return STATUS_SUCCESS;
}

static NTSTATUS OynaRetrieveInput(_In_ WDFREQUEST Request,
                                  _In_ size_t InputBufferLength,
                                  _In_ size_t Expected,
                                  _Outptr_ PVOID *Buffer)
{
    if (InputBufferLength < Expected) {
        return STATUS_BUFFER_TOO_SMALL;
    }
    return WdfRequestRetrieveInputBuffer(Request, Expected, Buffer, nullptr);
}

#pragma endregion

#pragma region adapter

static void OynaAdapterInit(_In_ POYNA_DEVICE_CONTEXT Context)
{
    IDDCX_ADAPTER_CAPS caps = {};
    caps.Size = sizeof(caps);
    caps.MaxMonitorsSupported = 1;
    caps.MaxDisplayPipelineRate = OYNA_MAX_PIPELINE_RATE;
    caps.EndPointDiagnostics.Size = sizeof(caps.EndPointDiagnostics);
    caps.EndPointDiagnostics.GammaSupport = IDDCX_FEATURE_IMPLEMENTATION_NONE;
    caps.EndPointDiagnostics.TransmissionType = IDDCX_TRANSMISSION_TYPE_WIRED_OTHER;
    caps.EndPointDiagnostics.pEndPointFriendlyName = L"Oyna Virtual Display";
    caps.EndPointDiagnostics.pEndPointManufacturerName = L"Oyna";
    caps.EndPointDiagnostics.pEndPointModelName = L"Oyna Virtual Display";

    IDDCX_ENDPOINT_VERSION version = {};
    version.Size = sizeof(version);
    version.MajorVer = 1;
    caps.EndPointDiagnostics.pFirmwareVersion = &version;
    caps.EndPointDiagnostics.pHardwareVersion = &version;

    /*  The adapter object gets its own context, which points back at the same
        state as the device object.  */
    WDF_OBJECT_ATTRIBUTES attributes;
    WDF_OBJECT_ATTRIBUTES_INIT_CONTEXT_TYPE(&attributes, OYNA_DEVICE_CONTEXT_WRAPPER);

    IDARG_IN_ADAPTER_INIT init = {};
    init.WdfDevice = Context->Device;
    init.pCaps = &caps;
    init.ObjectAttributes = &attributes;

    IDARG_OUT_ADAPTER_INIT initOut = {};
    NTSTATUS status = IddCxAdapterInitAsync(&init, &initOut);
    if (!NT_SUCCESS(status)) {
        return;
    }

    Context->Adapter = initOut.AdapterObject;
    WdfObjectGet_OYNA_DEVICE_CONTEXT_WRAPPER(initOut.AdapterObject)->Context = Context;
}

_Use_decl_annotations_
NTSTATUS OynaAdapterInitFinished(IDDCX_ADAPTER AdapterObject,
                                 const IDARG_IN_ADAPTER_INIT_FINISHED *pInArgs)
{
    POYNA_DEVICE_CONTEXT context = OynaContextOf(AdapterObject);
    if (context == nullptr) {
        return STATUS_INVALID_DEVICE_STATE;
    }

    if (!NT_SUCCESS(pInArgs->AdapterInitStatus)) {
        return STATUS_SUCCESS;
    }

    context->AdapterReady = TRUE;

    /*  The host may have asked for a monitor before the adapter was ready.  */
    if (context->MonitorRequested) {
        OynaMonitorCreate(context);
    }

    return STATUS_SUCCESS;
}

_Use_decl_annotations_
NTSTATUS OynaAdapterCommitModes(IDDCX_ADAPTER AdapterObject, const IDARG_IN_COMMITMODES *pInArgs)
{
    UNREFERENCED_PARAMETER(AdapterObject);
    UNREFERENCED_PARAMETER(pInArgs);

    /*  Nothing to program: the driver has no scan-out hardware, and IddCx owns
        the swap chain.  */
    return STATUS_SUCCESS;
}

#pragma endregion

#pragma region monitor

NTSTATUS OynaMonitorCreate(_In_ POYNA_DEVICE_CONTEXT Context)
{
    WdfWaitLockAcquire(Context->MonitorLock, nullptr);
    if (Context->MonitorPresent) {
        WdfWaitLockRelease(Context->MonitorLock);
        return STATUS_SUCCESS;
    }
    const OYNA_MODE mode = Context->Mode;
    const UINT32 serial = Context->Serial;
    WdfWaitLockRelease(Context->MonitorLock);

    NTSTATUS status = OynaBuildEdid(mode.Width, mode.Height, mode.RefreshMilliHz, serial, Context->Edid);
    if (!NT_SUCCESS(status)) {
        return status;
    }

    WDF_OBJECT_ATTRIBUTES attributes;
    WDF_OBJECT_ATTRIBUTES_INIT_CONTEXT_TYPE(&attributes, OYNA_MONITOR_CONTEXT_WRAPPER);

    IDDCX_MONITOR_INFO info = {};
    info.Size = sizeof(info);
    info.MonitorType = DISPLAYCONFIG_OUTPUT_TECHNOLOGY_INDIRECT_WIRED;
    info.ConnectorIndex = 0;
    info.MonitorDescription.Size = sizeof(info.MonitorDescription);
    info.MonitorDescription.Type = IDDCX_MONITOR_DESCRIPTION_TYPE_EDID;
    info.MonitorDescription.DataSize = OYNA_EDID_SIZE;
    info.MonitorDescription.pData = Context->Edid;
    info.MonitorContainerId = OYNA_MONITOR_CONTAINER_ID;

    IDARG_IN_MONITORCREATE create = {};
    create.ObjectAttributes = &attributes;
    create.pMonitorInfo = &info;

    IDARG_OUT_MONITORCREATE createOut = {};
    status = IddCxMonitorCreate(Context->Adapter, &create, &createOut);
    if (!NT_SUCCESS(status)) {
        return status;
    }

    WdfObjectGet_OYNA_MONITOR_CONTEXT_WRAPPER(createOut.MonitorObject)->Context = Context;

    IDARG_OUT_MONITORARRIVAL arrivalOut = {};
    status = IddCxMonitorArrival(createOut.MonitorObject, &arrivalOut);
    if (!NT_SUCCESS(status)) {
        WdfObjectDelete(createOut.MonitorObject);
        return status;
    }

    WdfWaitLockAcquire(Context->MonitorLock, nullptr);
    Context->Monitor = createOut.MonitorObject;
    Context->MonitorPresent = TRUE;
    Context->EdidValid = TRUE;
    Context->Arrivals++;
    WdfWaitLockRelease(Context->MonitorLock);

    return STATUS_SUCCESS;
}

void OynaMonitorRemove(_In_ POYNA_DEVICE_CONTEXT Context)
{
    WdfWaitLockAcquire(Context->MonitorLock, nullptr);
    IDDCX_MONITOR monitor = Context->Monitor;
    const BOOLEAN present = Context->MonitorPresent;
    Context->Monitor = nullptr;
    Context->MonitorPresent = FALSE;
    Context->EdidValid = FALSE;
    WdfWaitLockRelease(Context->MonitorLock);

    if (!present || monitor == nullptr) {
        return;
    }

    IddCxMonitorDeparture(monitor);
    WdfObjectDelete(monitor);
}

NTSTATUS OynaMonitorApply(_In_ POYNA_DEVICE_CONTEXT Context,
                          _In_ const OYNA_MODE *Mode,
                          _In_ UINT32 Flags,
                          _In_ UINT32 Serial)
{
    WdfWaitLockAcquire(Context->MonitorLock, nullptr);
    const BOOLEAN unchanged = Context->MonitorPresent &&
                              Context->Mode.Width == Mode->Width &&
                              Context->Mode.Height == Mode->Height &&
                              Context->Mode.RefreshMilliHz == Mode->RefreshMilliHz &&
                              Context->Flags == Flags &&
                              Context->Serial == Serial;
    WdfWaitLockRelease(Context->MonitorLock);

    if (unchanged) {
        return STATUS_SUCCESS;
    }

    /*  The EDID carries the geometry, so a different shape needs a different
        monitor: depart, then arrive with the new description.  */
    OynaMonitorRemove(Context);

    WdfWaitLockAcquire(Context->MonitorLock, nullptr);
    Context->Mode = *Mode;
    Context->Flags = Flags;
    Context->Serial = Serial;
    Context->MonitorRequested = TRUE;
    OynaBuildModeList(Context, Mode);
    WdfWaitLockRelease(Context->MonitorLock);

    if (!Context->AdapterReady) {
        /*  EvtIddCxAdapterInitFinished will create it.  */
        return STATUS_SUCCESS;
    }

    return OynaMonitorCreate(Context);
}

NTSTATUS OynaMonitorUpdateModes(_In_ POYNA_DEVICE_CONTEXT Context, _In_ const OYNA_MODE *Mode)
{
    WdfWaitLockAcquire(Context->MonitorLock, nullptr);
    const BOOLEAN present = Context->MonitorPresent;
    const BOOLEAN sameGeometry = present &&
                                 Context->Mode.Width == Mode->Width &&
                                 Context->Mode.Height == Mode->Height;
    IDDCX_MONITOR monitor = Context->Monitor;
    const UINT32 flags = Context->Flags;
    const UINT32 serial = Context->Serial;
    WdfWaitLockRelease(Context->MonitorLock);

    if (!sameGeometry) {
        /*  No monitor yet, or a new size: that is an add, not an update.  */
        return OynaMonitorApply(Context, Mode, flags, serial);
    }

    WdfWaitLockAcquire(Context->MonitorLock, nullptr);
    Context->Mode = *Mode;
    OynaBuildModeList(Context, Mode);
    IDDCX_TARGET_MODE targets[OYNA_MAX_MODES];
    const UINT32 count = OynaBuildTargetModes(Context, targets);
    WdfWaitLockRelease(Context->MonitorLock);

    IDARG_IN_UPDATEMODES update = {};
    update.Reason = IDDCX_UPDATE_REASON_CONFIGURATION_CONSTRAINTS;
    update.TargetModeCount = count;
    update.pTargetModes = targets;

    return IddCxMonitorUpdateModes(monitor, &update);
}

#pragma endregion

#pragma region control interface

_Use_decl_annotations_
VOID OynaDeviceIoControl(WDFDEVICE Device,
                         WDFREQUEST Request,
                         size_t OutputBufferLength,
                         size_t InputBufferLength,
                         ULONG IoControlCode)
{
    POYNA_DEVICE_CONTEXT context = OynaContextOf(Device);
    NTSTATUS status = STATUS_INVALID_DEVICE_REQUEST;
    size_t written = 0;

    if (context == nullptr) {
        WdfRequestComplete(Request, STATUS_INVALID_DEVICE_STATE);
        return;
    }

    switch (IoControlCode) {
    case IOCTL_OYNA_IDD_ADD_MONITOR: {
        OYNA_IDD_ADD_MONITOR *in = nullptr;
        status = OynaRetrieveInput(Request, InputBufferLength, sizeof(*in), (PVOID *)&in);
        if (!NT_SUCCESS(status)) {
            break;
        }
        if (in->Size != sizeof(*in)) {
            status = STATUS_INVALID_PARAMETER;
            break;
        }
        OYNA_MODE mode;
        status = OynaClampMode(in->Width, in->Height, in->RefreshMilliHz, &mode);
        if (!NT_SUCCESS(status)) {
            break;
        }
        status = OynaMonitorApply(context, &mode, in->Flags, in->Serial);
        break;
    }

    case IOCTL_OYNA_IDD_UPDATE_MODES: {
        OYNA_IDD_UPDATE_MODES *in = nullptr;
        status = OynaRetrieveInput(Request, InputBufferLength, sizeof(*in), (PVOID *)&in);
        if (!NT_SUCCESS(status)) {
            break;
        }
        if (in->Size != sizeof(*in)) {
            status = STATUS_INVALID_PARAMETER;
            break;
        }
        OYNA_MODE mode;
        status = OynaClampMode(in->Width, in->Height, in->RefreshMilliHz, &mode);
        if (!NT_SUCCESS(status)) {
            break;
        }
        status = OynaMonitorUpdateModes(context, &mode);
        break;
    }

    case IOCTL_OYNA_IDD_REMOVE_MONITOR:
        OynaMonitorRemove(context);
        WdfWaitLockAcquire(context->MonitorLock, nullptr);
        context->MonitorRequested = FALSE;
        WdfWaitLockRelease(context->MonitorLock);
        status = STATUS_SUCCESS;
        break;

    case IOCTL_OYNA_IDD_STATUS: {
        OYNA_IDD_STATUS *out = nullptr;
        if (OutputBufferLength < sizeof(*out)) {
            status = STATUS_BUFFER_TOO_SMALL;
            break;
        }
        status = WdfRequestRetrieveOutputBuffer(Request, sizeof(*out), (PVOID *)&out, nullptr);
        if (!NT_SUCCESS(status)) {
            break;
        }
        RtlZeroMemory(out, sizeof(*out));
        WdfWaitLockAcquire(context->MonitorLock, nullptr);
        out->Size = sizeof(*out);
        out->MonitorCount = context->MonitorPresent ? 1 : 0;
        out->Width = context->Mode.Width;
        out->Height = context->Mode.Height;
        out->RefreshMilliHz = context->Mode.RefreshMilliHz;
        out->Flags = context->Flags;
        out->Arrivals = context->Arrivals;
        WdfWaitLockRelease(context->MonitorLock);
        written = sizeof(*out);
        status = STATUS_SUCCESS;
        break;
    }

    default:
        break;
    }

    WdfRequestCompleteWithInformation(Request, status, written);
}

#pragma endregion

#pragma region device

_Use_decl_annotations_
NTSTATUS OynaDeviceAdd(WDFDRIVER Driver, PWDFDEVICE_INIT DeviceInit)
{
    UNREFERENCED_PARAMETER(Driver);

    WDF_PNPPOWER_EVENT_CALLBACKS pnpCallbacks;
    WDF_PNPPOWER_EVENT_CALLBACKS_INIT(&pnpCallbacks);
    pnpCallbacks.EvtDeviceD0Entry = OynaDeviceD0Entry;
    pnpCallbacks.EvtDeviceReleaseHardware = OynaDeviceReleaseHardware;
    WdfDeviceInitSetPnpPowerEventCallbacks(DeviceInit, &pnpCallbacks);

    IDD_CX_CLIENT_CONFIG config;
    IDD_CX_CLIENT_CONFIG_INIT(&config);
    config.EvtIddCxDeviceIoControl = OynaDeviceIoControl;
    config.EvtIddCxAdapterInitFinished = OynaAdapterInitFinished;
    config.EvtIddCxAdapterCommitModes = OynaAdapterCommitModes;
    config.EvtIddCxParseMonitorDescription = OynaParseMonitorDescription;
    config.EvtIddCxMonitorGetDefaultDescriptionModes = OynaMonitorGetDefaultDescriptionModes;
    config.EvtIddCxMonitorQueryTargetModes = OynaMonitorQueryTargetModes;
    config.EvtIddCxMonitorAssignSwapChain = OynaMonitorAssignSwapChain;
    config.EvtIddCxMonitorUnassignSwapChain = OynaMonitorUnassignSwapChain;

    NTSTATUS status = IddCxDeviceInitConfig(DeviceInit, &config);
    if (!NT_SUCCESS(status)) {
        return status;
    }

    /*  The access control list comes from the INF's Security value: UMDF has no
        WdfDeviceInitAssignSDDLString.  */

    WDF_OBJECT_ATTRIBUTES attributes;
    WDF_OBJECT_ATTRIBUTES_INIT_CONTEXT_TYPE(&attributes, OYNA_DEVICE_CONTEXT_WRAPPER);
    attributes.EvtCleanupCallback = [](WDFOBJECT Object) {
        POYNA_DEVICE_CONTEXT_WRAPPER wrapper = WdfObjectGet_OYNA_DEVICE_CONTEXT_WRAPPER(Object);
        if (wrapper == nullptr || wrapper->Context == nullptr) {
            return;
        }
        POYNA_DEVICE_CONTEXT context = wrapper->Context;
        wrapper->Context = nullptr;
        if (g_OynaDeviceContext == context) {
            g_OynaDeviceContext = nullptr;
        }
        OynaSwapChainStop(context);
        delete context;
    };

    WDFDEVICE device = nullptr;
    status = WdfDeviceCreate(&DeviceInit, &attributes, &device);
    if (!NT_SUCCESS(status)) {
        return status;
    }

    status = IddCxDeviceInitialize(device);
    if (!NT_SUCCESS(status)) {
        return status;
    }

    POYNA_DEVICE_CONTEXT context = new OYNA_DEVICE_CONTEXT();
    context->Device = device;

    WDF_OBJECT_ATTRIBUTES lockAttributes;
    WDF_OBJECT_ATTRIBUTES_INIT(&lockAttributes);
    lockAttributes.ParentObject = device;

    status = WdfWaitLockCreate(&lockAttributes, &context->MonitorLock);
    if (!NT_SUCCESS(status)) {
        delete context;
        return status;
    }

    status = WdfWaitLockCreate(&lockAttributes, &context->SwapChainLock);
    if (!NT_SUCCESS(status)) {
        delete context;
        return status;
    }

    WdfObjectGet_OYNA_DEVICE_CONTEXT_WRAPPER(device)->Context = context;
    g_OynaDeviceContext = context;

    /*  The host opens this interface by GUID.  */
    return WdfDeviceCreateDeviceInterface(device, &s_OynaInterfaceGuid, nullptr);
}

_Use_decl_annotations_
NTSTATUS OynaDeviceD0Entry(WDFDEVICE Device, WDF_POWER_DEVICE_STATE PreviousState)
{
    UNREFERENCED_PARAMETER(PreviousState);

    POYNA_DEVICE_CONTEXT context = OynaContextOf(Device);
    if (context == nullptr) {
        return STATUS_INVALID_DEVICE_STATE;
    }

    if (context->Adapter == nullptr) {
        OynaAdapterInit(context);
    }

    return STATUS_SUCCESS;
}

_Use_decl_annotations_
NTSTATUS OynaDeviceReleaseHardware(WDFDEVICE Device, WDFCMRESLIST ResourcesTranslated)
{
    UNREFERENCED_PARAMETER(ResourcesTranslated);

    POYNA_DEVICE_CONTEXT context = OynaContextOf(Device);
    if (context != nullptr) {
        /*  The swap-chain thread must be gone before the OS tears the adapter
            down, or it would touch a deleted swap chain.  */
        OynaSwapChainStop(context);
    }

    return STATUS_SUCCESS;
}

#pragma endregion

extern "C" BOOL WINAPI DllMain(_In_ HINSTANCE Instance, _In_ UINT Reason, _In_opt_ LPVOID Reserved)
{
    UNREFERENCED_PARAMETER(Instance);
    UNREFERENCED_PARAMETER(Reason);
    UNREFERENCED_PARAMETER(Reserved);
    return TRUE;
}

_Use_decl_annotations_
extern "C" NTSTATUS DriverEntry(PDRIVER_OBJECT DriverObject, PUNICODE_STRING RegistryPath)
{
    WDF_DRIVER_CONFIG config;
    WDF_DRIVER_CONFIG_INIT(&config, OynaDeviceAdd);

    WDF_OBJECT_ATTRIBUTES attributes;
    WDF_OBJECT_ATTRIBUTES_INIT(&attributes);

    return WdfDriverCreate(DriverObject, RegistryPath, &attributes, &config, WDF_NO_HANDLE);
}
