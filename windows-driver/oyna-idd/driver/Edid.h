/*++

    Builds the 128-byte EDID block that describes the virtual monitor.

    Windows reads the EDID to name the monitor, to learn its physical size and
    to bound the modes it will accept. The modes themselves come from
    EvtIddCxMonitorGetDefaultDescriptionModes; the EDID is what makes the OS
    believe they belong to a real panel.

    The detailed timing descriptor is the monitor's *preferred* mode, which is
    the one Windows picks first. Its pixel clock field is 16 bits of 10 kHz, so
    it tops out at 655.35 MHz: a 4K 240 Hz mode does not fit and falls back to a
    placeholder, while the range-limits descriptor still covers the real mode so
    the mode list is accepted.

--*/

#pragma once

/*  windows.h first: wudfwdm.h uses the SAL annotations that windows.h pulls in
    through sal.h, and Edid.cpp includes this header before anything else.
    wudfwdm.h rather than ntddk.h because this is a user-mode driver, and
    ntstatus.h because wudfwdm.h declares NTSTATUS but not its values.  */
#include <windows.h>
#include <wudfwdm.h>
#include <ntstatus.h>

/*  The EDID block is always 128 bytes.  */
#define OYNA_EDID_SIZE 128

/*  Fills `out` with an EDID 1.4 block describing a `width` x `height` panel at
    `refresh_millihz`, with `serial` as its serial number.

    Returns STATUS_INVALID_PARAMETER when the geometry is outside what an EDID
    can express, so the caller refuses the add instead of creating a monitor
    Windows will ignore.  */
NTSTATUS OynaBuildEdid(_In_ UINT32 Width,
                       _In_ UINT32 Height,
                       _In_ UINT32 RefreshMilliHz,
                       _In_ UINT32 Serial,
                       _Out_writes_(OYNA_EDID_SIZE) UCHAR *Out);
