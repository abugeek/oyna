/*++
    Oyna virtual display: the control interface between the host and the
    IddCx driver (Phase 3 plan 11 M1).

    The driver creates a display that matches the viewer — 2732x2048 at 120 Hz
    for an iPad Pro, 2560x1440 at 240 Hz for a gaming monitor — so a game
    renders at the viewer's size and rate even on a headless PC or one whose own
    monitor is 60 Hz.

    The driver does not deliver frames. Desktop Duplication and Windows.Graphics
    .Capture see the virtual output like any other, which keeps the existing
    zero-copy capture -> NVENC path untouched.

    The host opens the adapter's device interface and sends these IOCTLs. The
    interface is ACL'd to the interactive user and Administrators, so a session
    can add a monitor without an elevation prompt after the driver is installed.

    This header is the contract. `crates/windows-host/src/virtual_display.rs`
    mirrors it, and a test there asserts the two agree.
--*/

#ifndef OYNA_IDD_H
#define OYNA_IDD_H

/*  winioctl.h rather than devioctl.h: it defines CTL_CODE in both the kernel
    and the user-mode driver build, and this header is shared by both.  */
#include <winioctl.h>

#ifdef __cplusplus
extern "C" {
#endif

/*  Device type for the control interface. Any value not used by Microsoft is
    fine; this one is arbitrary and stable.  */
#define OYNA_IDD_DEVICE_TYPE 0x9C41

/*  The interface name the host opens. The driver publishes it with
    IoRegisterDeviceInterface under this GUID.  */
/*  {6F2C1E4A-9B3D-4C57-8A21-5D0E7B4F9C38}  */
#define OYNA_IDD_INTERFACE_GUID \
    { 0x6f2c1e4a, 0x9b3d, 0x4c57, { 0x8a, 0x21, 0x5d, 0x0e, 0x7b, 0x4f, 0x9c, 0x38 } }

/*  Flags for OYNA_IDD_ADD_MONITOR::Flags.  */
/*  Ask for an HDR10 monitor (plan 11 M4). Ignored by a build without it.  */
#define OYNA_IDD_FLAG_HDR 0x00000001

/*  The largest monitor this driver will create, in pixels per side. A viewer
    larger than this is clamped rather than refused: a session at a slightly
    wrong size beats no session.  */
#define OYNA_IDD_MAX_SIDE 8192

/*  The refresh range the driver accepts, in millihertz.  */
#define OYNA_IDD_MIN_REFRESH_MILLIHZ 24000
#define OYNA_IDD_MAX_REFRESH_MILLIHZ 480000

/*  Adds a monitor shaped like the viewer. Replaces any monitor already added,
    so a second call is an update rather than a second display.  */
typedef struct _OYNA_IDD_ADD_MONITOR {
    /*  sizeof(OYNA_IDD_ADD_MONITOR). Checked, so an older host is refused
        rather than misread.  */
    UINT32 Size;
    UINT32 Width;
    UINT32 Height;
    /*  Refresh in millihertz: 120000 is 120 Hz. Millihertz because 59.94 Hz is
        a real mode and rounding it to 60 makes the OS pick a different one.  */
    UINT32 RefreshMilliHz;
    UINT32 Flags;
    /*  EDID serial. The OS treats a monitor with the same serial as the same
        monitor, so a reconnect keeps its position in the desktop topology.  */
    UINT32 Serial;
} OYNA_IDD_ADD_MONITOR;

/*  Changes the modes of the monitor already added, without removing it. The
    window moved to another screen on the viewer, or the person changed the
    frame rate.  */
typedef struct _OYNA_IDD_UPDATE_MODES {
    UINT32 Size;
    UINT32 Width;
    UINT32 Height;
    UINT32 RefreshMilliHz;
} OYNA_IDD_UPDATE_MODES;

/*  What the driver currently has, so the host can tell "already there" from
    "the add failed".  */
typedef struct _OYNA_IDD_STATUS {
    UINT32 Size;
    /*  0 or 1: this driver creates at most one monitor.  */
    UINT32 MonitorCount;
    UINT32 Width;
    UINT32 Height;
    UINT32 RefreshMilliHz;
    UINT32 Flags;
    /*  How many times a monitor has arrived, so a host can tell a fresh
        arrival from a stale one after a driver restart.  */
    UINT32 Arrivals;
} OYNA_IDD_STATUS;

#define IOCTL_OYNA_IDD_ADD_MONITOR \
    CTL_CODE(OYNA_IDD_DEVICE_TYPE, 0x800, METHOD_BUFFERED, FILE_WRITE_DATA)
#define IOCTL_OYNA_IDD_UPDATE_MODES \
    CTL_CODE(OYNA_IDD_DEVICE_TYPE, 0x801, METHOD_BUFFERED, FILE_WRITE_DATA)
#define IOCTL_OYNA_IDD_REMOVE_MONITOR \
    CTL_CODE(OYNA_IDD_DEVICE_TYPE, 0x802, METHOD_BUFFERED, FILE_WRITE_DATA)
#define IOCTL_OYNA_IDD_STATUS \
    CTL_CODE(OYNA_IDD_DEVICE_TYPE, 0x803, METHOD_BUFFERED, FILE_READ_DATA)

#ifdef __cplusplus
}
#endif

#endif /* OYNA_IDD_H */
