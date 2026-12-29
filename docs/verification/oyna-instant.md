# Oyna Instant

## Shared windows

The sender renews the three-second freshness window on each capture. Unchanged pixels keep the same opaque `frameId`. A change, an interruption of three seconds or more, or a new share starts a new revision. Only the authorized viewer sees it. The viewer continues polling the index for withdrawal, files and alerts. It skips the frame request only while it displays that revision. Older peers can omit the field.

The Apple preview test counts 921,600 pixel bytes for twenty polls of an unchanged window, down from 18,432,000 with one 640 × 360 BGRA frame per poll. That saves 95% of the raw frame payload in this scenario. Index messages, TLS overhead, capture work and real network conditions are outside the test.

The Windows CPU sampler reuses its output and reads rows directly from a locked bitmap. A .NET 8 Release comparison on Apple silicon used preallocated BGRA input, four warmup iterations and forty measured iterations. The baseline copied the full surface before sampling, as the old managed capture path did. All 25 output comparisons matched across five input sizes and the preview and four watch modes.

| 3840 × 2160 input | Previous managed bytes per sample | After setup |
| --- | ---: | ---: |
| Window preview | 34,099,248 | 0 |
| Watch | 33,178,672 | 0 |

These figures exclude the GPU surface readback, native buffers, UI updates and encoding. The allocation regression test uses `GC.GetAllocatedBytesForCurrentThread` around the sampler alone.

## Windows device cards

Use the matching ABI 25 DLL. A return value of 1 from `oyna_session_pre_connect` means the worker has accepted the request. The worker waits 100 ms before attempting the handshake. A new hover, leaving the card, hiding the window or opening a session invalidates pending work. Only an exact match on the request and device runtime can reuse a ready connection. A ready connection expires after three seconds.

## Repeatable checks

```sh
cargo test -p oyna-drop
cargo test -p oyna-viewer --test session preconnect
cargo test -p oyna-win-ffi --lib hover_returns
swift test --package-path apple-client-core --filter SharedPreviewTests
dotnet test windows-app/Oyna.WinUI.Tests/Oyna.WinUI.Tests.csproj --filter SharedPixelsTests
```

For a hardware comparison, use the same host, network, codec and display settings for each run. Record click to first presented frame with a cold click and after a 500 ms hover. Report median and p95 separately. Verify that crossing cards quickly, keyboard focus loss and battery power leave no standby session. Check a still window, movement, hiding and reopening it, and revoking view access during transfer. Record application CPU, managed allocations and network bytes separately.
