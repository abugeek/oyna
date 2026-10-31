# WS-08 — UI (React / TypeScript) and the IPC Contract

**Branch:** `quality/ws08-ui-ipc` · **Wave:** 1

## Goal

The viewer UI does no React work per frame, leaks no GPU or listener resources, shows
the first frame reliably, and has an IPC contract that is checked in **both**
directions. The lint and compiler settings get stricter in steps that each land green.

## Owns

`ui/**` (including `ui/eslint.config.js`, `ui/tsconfig*.json`, `ui/package.json`) and
`scripts/check-ipc.mjs`.

## Must not

Split `StreamView.tsx` into modules, or run a formatter over the whole UI. Both are
WS-14, because they would conflict with everyone. Small extractions you need for a fix
are fine.

## Findings

UI-01, UI-02, UI-03, UI-04, SCRIPT-01, TOOL-02, PERF-4.

## Steps

### 1. Make the IPC check bidirectional (SCRIPT-01, UI-04), first
`scripts/check-ipc.mjs` must fail when:
- a `#[tauri::command]` registered in `generate_handler![...]` has no `IpcCommands` entry
  (today's gap: `report_qos_feedback`, `send_host_clipboard`)
- an `IpcCommands` entry has no Rust command (this check exists already, so keep it)
- argument names or arity differ (keep and extend)
- an `app.emit("x", …)` / `emit_to` event name in `src-tauri/src/**` has no `IpcEvents`
  entry, or the reverse
- any file other than `ui/src/lib/ipc.ts` imports `invoke` from `@tauri-apps/api/core`,
  or `listen` from `@tauri-apps/api/event`

Then add the two missing commands to `ui/src/types/ipc.ts`, with exact argument and
return types read from `main.rs`. Tighten `SavedPeerProfile.osKind` and `.protocol` to
the existing union types, if the Rust serde enums guarantee those values. Check the
serde `rename_all`.

### 2. First-frame and per-frame fixes (UI-01, PERF-4)
In `UnifiedStreamPlayer.tsx`:
- `pendingEncodedRef` is filled while the decoder is unconfigured, but never replayed.
  After `decoder.configure(...)`, drain it: drop entries until the first keyframe, then
  `decode()` the rest in order. Cap it at about 30 entries (as today), and clear it on
  reset.
- `setDecodeLatencyMs` inside `VideoDecoder.output` causes a React render per frame.
  Store the value in a ref (`decodeLatencyRef.current = …`), and publish it to state
  from the existing 1 Hz metrics interval. Search the rest of the file and
  `MacViewport.tsx` for any other `set*` calls in `output`, `requestAnimationFrame` or
  `mousemove` handlers.
- `hev1` / Annex-B: confirm which bitstream format the configured codec string expects
  (WebCodecs: with no `description`, H.264/HEVC are treated as Annex-B). Fix the
  conversion only if a test stream proves it wrong. Use a recorded stream from
  `docs/verification/data/`.

### 3. WebGPU and resource cleanup (UI-02)
In `MacViewport.tsx`:
- In the WebGPU init effect, track `let disposed = false`. If `requestAdapter` or
  `requestDevice` resolves after unmount, call `device.destroy()` immediately. On
  unmount: `context.unconfigure()`, then `device.destroy()`, then cancel the
  `requestAnimationFrame` loop.
- `renderWebGpu`: allocate the uniform `ArrayBuffer` and its `Float32Array`/`Uint32Array`
  views once (in a ref), and overwrite them each frame.
- File drop: stream `File` chunks (`file.stream()`, or `slice()` + `arrayBuffer()`)
  instead of `Array.from(new Uint8Array(buffer))`. Check how the Rust command accepts
  bytes. If the arg is `Vec<u8>` over JSON, every byte becomes a number. A binary
  channel or base64 would be a cross-workstream request to WS-06; note it, don't change
  Rust.

### 4. Listener race, catches, mojibake (UI-03)
- Write one helper in `ui/src/lib/ipc.ts` that every listener uses:

  ```ts
  export function useIpcEvent<K extends keyof IpcEvents>(
    name: K, handler: (payload: IpcEvents[K]) => void, deps: DependencyList,
  ): void {
    useEffect(() => {
      let disposed = false;
      let unlisten: UnlistenFn | undefined;
      onIpcEvent(name, handler)
        .then((fn) => { if (disposed) fn(); else unlisten = fn; })
        .catch(warnOnReject(`listen:${String(name)}`));
      return () => { disposed = true; unlisten?.(); };
    }, deps);
  }
  ```

  Migrate the components to it.
- The 17 `catch {}` blocks in `StreamView.tsx` are **not** empty. Most have a comment
  ("already stopped") or return a fallback. Review each one. Keep the deliberate ones,
  but make the reason precise, and narrow them where possible (for example, catch only
  `InvalidStateError`). Any that hide real failures get `console.warn` or
  `warnOnReject`. Don't blanket-change them.
- Mojibake (`â€¦`, `Ã—`, `Â±`): restore the intended characters (`…`, `×`, `±`), and make
  sure the file is saved as UTF-8. Search all of `ui/src`.
- Duplicate IPC types in `StreamView.tsx` (`StreamInfo`, `StreamMetrics`, `OynaHost`):
  import them from `types/ipc.ts`.

### 5. Ratchet the lint and compiler settings (TOOL-02), in green steps
Turn on one setting per commit, fixing violations in the same commit:
1. ESLint: switch to `tseslint.configs.strictTypeChecked` (with `projectService`). Add
   `no-floating-promises`, `no-misused-promises` (`checksVoidReturn.attributes: false`),
   and `no-restricted-imports` for raw `invoke`/`listen` (with an override for
   `src/lib/ipc.ts`). Keep `--max-warnings 0`.
2. tsconfig: `noImplicitOverride`, `noImplicitReturns`, `noFallthroughCasesInSwitch`.
3. tsconfig: `noUncheckedIndexedAccess`. This is the biggest diff. If it's huge, land it
   as its own PR right after this one.
4. tsconfig: `exactOptionalPropertyTypes`, if it's tractable. Otherwise leave it for
   WS-14, with a note.

Check the current major versions of `typescript-eslint`, ESLint and TypeScript with
`npm view`, and pin them. Don't trust the audit's versions.

### 6. Unit tests (new)
Add Vitest (`ui/vitest.config.ts`, script `"test": "vitest run"`):
- `lib/ipc.test.ts`: `warnOnReject` logs, and `useIpcEvent` unsubscribes when unmounted
  before the promise resolves (mock `@tauri-apps/api/event`).
- `lib/hevc.test.ts`: Annex-B parsing on a few NAL fixtures.
- `lib/opusAudio.test.ts` / `tileAudio.test.ts`: packet framing.

Ask WS-01 (cross-workstream request) to add `npm --prefix ui run test` to CI.

## Verify

```bash
npm --prefix ui run typecheck
```

```bash
npm --prefix ui run lint
```

```bash
npm --prefix ui run test
```

```bash
npm run check:ipc
```

Then `npm run tauri:dev`: connect, check that the first frame appears immediately (no
wait for the next keyframe), and open and close the viewer 20 times. In WebView2
DevTools → Performance, there should be no React commits per decoded frame, and the
GPU process memory should stay flat.

## Done when

- `check:ipc` checks both directions, plus events and import bans, and passes.
- The UI-01 to UI-04 fixes land with tests where they're testable.
- The strict ESLint config is on, plus at least ratchet steps 1–3.
