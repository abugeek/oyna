# Desktop connection audit — 29 October 2026

Both directions rendered real desktops through OrchardPane's Tauri app. These are live application tests, not the earlier standalone protocol probe. Hosts and sessions started for the audit are now stopped; the Windows app remains open.

## Windows → Mac mini

- Connected using Devices → Mac mini OrchardStream (`192.168.1.3:5901`) → Connect.
- Initial attempts failed: first the Mac was locked, then a host launched directly over SSH received ScreenCaptureKit error -3801 (capture permission denied).
- Launching the same host through the Mac's existing desktop Terminal launcher passed the capture permission preflight and allowed streaming. This establishes a launch-context permission difference, not a need to delete either allowlist entry.
- Visually verified the real Mac desktop at 1920×1080, H.264/UDP. Clicked TextEdit and verified it came to the foreground. Later verified corrected pointer geometry by clicking Scan Network in the Mac app without moving its window.
- Observed RTT approximately 3–5 ms. Static desktops yielded low frame rates; motion and later management sessions reached approximately 60 fps. This was not a controlled motion/latency benchmark.
- The first successful test ran 10:41:18–10:42:31 local time. Host logs confirmed `capture stopped` and `client disconnected` after closing the viewer.
- The Mac encoder reported unsupported low-latency quality properties, then successfully fell back to a hardware encoder. No transport failure was established from those warnings.

## Mac mini → Windows

- Built and launched the full OrchardPane.app on the Mac; Windows hosting was started using Share Screen → Start Sharing Screen, on `192.168.1.5:5901`.
- First failure: fallback discovery labelled the PIN-protected host unpaired. Client sent plaintext; Windows logged a TLS invalid-content-type error and Mac showed EOF. Fixed unknown security handling and visually verified the new PIN prompt.
- Second failure: PIN authentication succeeded (`tls+udp`), but the viewer was black. Windows repeatedly destroyed/recreated NVENC sessions on `NeedMoreInput`. Quality presets inherited lookahead, incompatible with the synchronous single-input-surface pipeline. Disabled lookahead and enabled zero reorder delay; added a regression test preserving unrelated spatial AQ flags.
- Final session authenticated at 10:59:01 and ended at 11:00:51 local time (about 110 seconds). Mac OrchardPane visibly rendered the Windows desktop. Observed its UI at approximately 60–61 received fps; Windows logged approximately 60 encoded fps and 2.4–3.9 ms encode time in later samples. These are not display-presentation or glass-to-glass measurements.
- A Windows → Mac management viewer was briefly used to operate and observe the Mac client. This created a recursive screen image. It was removed at 11:00:16; reverse streaming continued alone for about 35 seconds.
- Session-end sender counters: 6,335 frames sent, 79,056 packets, 85,593,794 bytes, 256 dropped frames, 336 dropped packets, 26,281 retransmits, 849 uplink NACKs, zero send errors. The losses occurred during the recursive management workload; later sampled receiver reports showed zero lost packets/NACKs. These counters do not justify a loss-free result or a general network-performance conclusion.
- The `NeedMoreInput` restart loop did not recur in the final session.
- Quit the Mac app to disconnect. Windows released encoder resources and logged client disconnected; shutdown also logged a missing TLS `close_notify` warning. Then stopped Windows hosting through the UI and verified no listener on port 5901. Stopped the audit Mac host as well.

## Changes

1. Serialize unified-player connect and teardown operations; skip cancelled queued attempts during React StrictMode replay. One Connect click now produces one session rather than two concurrent attempts.
2. Report TCP-fallback discovery security as unknown. Offer PIN entry or explicit connection without a PIN instead of silently assuming legacy plaintext.
3. Map pointer/wheel coordinates to the contained image, including letterboxing, and honor the Windows host's advertised pointer dimensions.
4. Disable inherited NVENC lookahead for the synchronous single-surface pipeline and request zero reorder delay. Regression test covers the inherited-lookahead case.
5. Remove fabricated latency defaults and fixed 1.1 ms playout value. Label the partial estimate accurately and mark display latency unmeasured.
6. Restore an active host's actual PIN from backend status when returning to Share Screen. Verified start → Devices → Share Screen retained the same PIN; stopped this brief host afterward.

## Validation and limits

Windows: formatting, Clippy workspace/all-targets with warnings denied, workspace tests excluding Tauri, UI typecheck/lint/build, IPC consistency, and diff whitespace checks pass. Workspace tests: 267 passed; one interactive keyboard test remains ignored. The real NVENC regression was also validated by successful live reverse playback.

The Mac app builds successfully; its build emits existing platform warnings. Source fixes were copied to its checkout, preserving its pre-existing `macos-host/build.sh` mode change. Build-generated binaries/schema files remain there. No commits were created.

Not verified: audio quality, clipboard synchronization, reverse keyboard/mouse operation, consent/view-only controls, 120 fps, HEVC/AV1 playback, prolonged stability, or measured glass-to-glass latency. Windows DXGI polling logs show very high timeout counts; CPU impact has not been profiled. mDNS unregister emitted library error-level messages on shutdown. TLS close-notify handling and network loss under a controlled non-recursive motion workload remain follow-ups.

## Evidence

`data/desktop-audit-2026-10-29/` contains:

- `windows-to-mac-app-host.log`: first successful app session, host capture and disconnect.
- `mac-host-combined.log`: later management capture sessions.
- `mac-client-app.log`: reverse app connection attempts and negotiated transports.
- `windows-live-debug.log`: detailed Windows host startup, authentication, NVENC failures before the fix, successful final capture, receiver reports, and shutdown.
- `workspace-tests.log`: final workspace test output.

Older attempt logs and `scripts/desktop-connection-audit.py` remain as history; their protocol-probe results do not substitute for the application tests above. Pairing PINs in runtime logs are expired because the audit hosts were stopped.

NVENC behavior reference: [NVIDIA encoder programming guide, Look-ahead](https://docs.nvidia.com/video-technologies/video-codec-sdk/13.1/nvenc-video-encoder-api-prog-guide/index.html).
