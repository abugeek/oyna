# Spike N1 & Phase 2 D7: Windows Wi-Fi Priority Marking & Background Scan Suppression

**Date:** 2026-11-05  
**Component:** `crates/oyna-transport`, `crates/windows-host`, `crates/viewer`  
**Relevant Plans:** Plan 10 (N1, M4), Phase 2 (D7 Bad Wi-Fi, Effortless Connection)

---

## 1. Executive Summary

On Windows, standard BSD socket options (`setsockopt(..., IP_TOS, 0x88)`) return `0` (Success) from Winsock, yet the TCP/IP kernel stack bleaches the DSCP bits to `0x00` on the wire unless a machine is domain-joined and managed by Active Directory QoS Group Policy. Furthermore, plain `IP_TOS` never triggers 802.11 WMM (Wireless Multimedia) priority tagging in the Wi-Fi NDIS miniport driver, leaving latency-sensitive game streaming datagrams queued in Best Effort (AC_BE) behind background bulk transfers.

Additionally, the Windows WLAN AutoConfig service performs periodic background network channel scans every 60 seconds to detect nearby BSSIDs. During a background scan, the Wi-Fi radio hops off-channel for 100–200 ms, causing severe latency spikes, buffer bloat, and burst packet drops.

This implementation resolves both issues:
1. **qWAVE Priority Marking (`qwave.dll`)**: Uses the Quality Windows Audio/Video Experience (qWAVE) API (`QOSCreateHandle`, `QOSAddSocketToFlow` with `QOSTrafficTypeAudioVideo`, `QOS_NON_ADAPTIVE_FLOW`) to mark video datagrams with **DSCP AF41 (`0x88`)** and 802.11 **WMM Video priority (AC_VI, User Priority 5)** on the wire without requiring administrative privileges.
2. **WLAN Media Streaming Mode (`wlanapi.dll`)**: Uses the Native Wifi API (`WlanOpenHandle`, `WlanEnumInterfaces`, `WlanSetInterface(wlan_intf_opcode_media_streaming_mode, TRUE)`) to suppress background channel scans for the duration of the streaming session, automatically reverting on session termination or process exit.

---

## 2. Technical Deep Dive

### A. Plain `IP_TOS` vs qWAVE (`qwave.dll`)

| Mechanism | Winsock Return | Wire DSCP (Unprivileged) | 802.11 WMM Tagging | Requirements |
|---|---|---|---|---|
| `setsockopt(IP_TOS)` | `0` (Success) | Bleached to `0x00` (Best Effort) | None (`AC_BE`) | Standard socket API |
| **qWAVE Flow (`QOSAddSocketToFlow`)** | `TRUE` | **`AF41` (`0x88`)** | **`AC_VI` (User Priority 5)** | Standard user rights, `qwave.dll` |

Windows requires applications requesting priority queueing to establish an explicit traffic flow with the qWAVE subsystem. `oyna-transport` implements:
- `QosTrafficType::AudioVideo`: Requests `QOSTrafficTypeAudioVideo` (`3`), mapping to DSCP AF41 and 802.11 WMM AC_VI.
- `QOS_NON_ADAPTIVE_FLOW`: Requests fixed non-adaptive bandwidth reservation, bypassing Windows adaptive rate probing so Oyna's own delay-gradient ABR retains complete control over pacing and bitrate.
- `QosFlowGuard`: RAII handle managing `QOSRemoveSocketFromFlow` and `QOSCloseHandle` upon drop.

### B. WLAN Media Streaming Mode (`wlanapi.dll`)

When connected to a Wi-Fi Access Point, Windows periodically scans all available 2.4 GHz, 5 GHz, and 6 GHz channels to refresh the available networks list in the taskbar. During each channel switch, the radio stops transmitting and receiving on the associated channel for 100–200 ms.

By opening a client handle via `WlanOpenHandle` and issuing:
```c
BOOL enable = TRUE;
WlanSetInterface(
    hClient,
    &interfaceGuid,
    wlan_intf_opcode_media_streaming_mode,
    sizeof(BOOL),
    &enable,
    NULL
);
```
the WLAN AutoConfig service disables routine periodic scans while retaining connection health monitoring.
- Closing the handle via `WlanCloseHandle` automatically restores default scanning behavior.
- `WlanMediaStreamingGuard` provides RAII cleanup across all active Wi-Fi interfaces.

---

## 3. Integration Points

### 1. `oyna-transport`
- `crates/oyna-transport/src/qos_windows.rs`:
  - `QosApi` trait and `WasapiQosApi` Win32 FFI implementation.
  - `apply_qwave_marking`: Enrolls UDP sockets in qWAVE priority flows.
  - `QosFlowGuard`: Handles clean removal and teardown.
- `crates/oyna-transport/src/wifi_windows.rs`:
  - `WlanApi` trait and `RealWlanApi` Win32 FFI implementation.
  - `enable_media_streaming_mode`: Enumerates interfaces and activates media streaming mode.
  - `WlanMediaStreamingGuard`: Reverts interface opcodes on drop.
- `crates/oyna-transport/src/sender/mod.rs`:
  - `ThreadedSender` applies `apply_qwave_marking` to the connected UDP socket and sets `dscp_marked = true`.
  - Automatically enables WLAN Media Streaming Mode while the sender runs.

### 2. `windows-host`
- `crates/windows-host/src/wifi.rs`: Re-exports WLAN media mode controls.
- `crates/windows-host/src/host.rs`: `run_with_shutdown_observer` and `cast_to_observer` activate `enable_media_streaming_mode()`.

### 3. `viewer`
- `crates/viewer/src/wifi_windows.rs` and `crates/viewer/src/qos_windows.rs`: Exposes Wi-Fi controls for the client.
- `crates/viewer/src/connect.rs` and `crates/viewer/src/session.rs`:
  - Enrolls the viewer's UDP socket in qWAVE so authenticated uplink NACKs, RTCP loss reports, and input datagrams receive Video/Voice priority over half-duplex Wi-Fi.
  - Holds `_wifi_guard` in `SessionLink` for the duration of the viewer session.

---

## 4. Verification & Testing

1. **qWAVE Flow Lifecycle Unit Test**:
   - `test_qos_flow_guard_lifecycle` verifies handle creation, flow addition with `QosTrafficType::AudioVideo`, flow ID tracking, and clean removal on drop.
2. **WLAN Media Streaming Mode Lifecycle Unit Test**:
   - `test_media_streaming_guard_lifecycle` verifies multiple interface enumeration, activation of `wlan_intf_opcode_media_streaming_mode`, and restoration of all interfaces upon guard drop.
3. **Cross-Platform Compilation**:
   - Verified on Windows target (`cargo check --target x86_64-pc-windows-gnu`) for `oyna-transport`, `oyna-windows-host`, and `oyna-viewer`.
   - Verified on non-Windows fallback targets (macOS / Linux) where `apply_qwave_marking` and `enable_media_streaming_mode` cleanly return `None` and fall back to standard `IP_TOS`.
