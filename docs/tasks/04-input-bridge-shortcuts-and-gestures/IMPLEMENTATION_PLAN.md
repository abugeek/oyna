# Task 04: Input Bridge, OS Keyboard Hooks, Shortcuts, Gestures & Scroll Physics

## 1. Objective
Fix **BUG-03** ("most of the shortcuts don't work, like mac swap, spotlight and etc.") by resolving six distinct architectural and implementation defects across [`ui/src/components/MacViewport.tsx`](../../../ui/src/components/MacViewport.tsx), [`ui/src/App.tsx`](../../../ui/src/App.tsx), [`crates/mac-input-bridge`](../../../crates/mac-input-bridge/src/lib.rs), and [`src-tauri/src/main.rs`](../../../src-tauri/src/main.rs).

---

## 2. Root-Cause Analysis (Why Shortcuts & Gestures Currently Fail)

### Defect 1: Toolbar Buttons Steal Focus from `<canvas>` (`MacViewport.tsx` L164 & `App.tsx` L203–215)
- In [`MacViewport.tsx`](../../../ui/src/components/MacViewport.tsx) (L134–173), `onKeyDown` and `onKeyUp` are bound **only** to `<canvas tabIndex={0}>`.
- `<canvas>` is **only** focused inside `handleMouseDown` (`e.currentTarget.focus()` at L95).
- **Consequences**:
  1. Immediately after connecting to a device, `<canvas>` is not focused—pressing any shortcut (`Ctrl+C`, `Spotlight`, etc.) or typing does nothing until the user clicks inside the canvas.
  2. When the user clicks **any** button in `<header>` (e.g., `Spotlight (⌘Space)`, `Mac ⌘ Swap: ON`, `Mission Control`), the browser moves DOM focus to that `<button>`. Even if `Spotlight` opens on the remote Mac, the user cannot type into Spotlight because `<canvas>` lost focus!

### Defect 2: Zero-Delay Gesture Chord Bursting Drops Modifiers on macOS (`main.rs` L133–153)
In [`src-tauri/src/main.rs`](../../../src-tauri/src/main.rs) (L139–151):
```rust
    let chord = MacInputBridge::synthesize_gesture(gesture);
    let sessions = state.sessions.lock().await;
    if let Some(handle) = sessions.get(&mac_id) {
        for step in chord {
            let _ = handle
                .cmd_tx
                .send(SessionCommand::KeyEvent {
                    down: step.down,
                    keysym: step.keysym,
                })
                .await;
        }
    }
```
All 4 `KeyEvent` packets (`Modifier Down` → `Key Down` → `Key Up` → `Modifier Up`) are pushed into the channel and written to the TCP socket within **microseconds** (often coalesced into a single TCP packet).
- **Why macOS ignores this**: Apple's `screensharingd` translates RFB `KeyEvent` messages into `CGEvent`s. When `Command_L (0xFFE7)` down, `Space (0x0020)` down, `Space` up, and `Command_L` up arrive in the same 0ms batch, `screensharingd` either fails to latch the `kCGEventFlagMaskCommand` / `kCGEventFlagMaskControl` modifier state onto the main key event or macOS WindowServer rejects 0ms system gestures (`Mission Control ⌃↑`, `App Exposé ⌃↓`, `Spaces ⌃←/⌃→`, `Spotlight ⌘Space`).

### Defect 3: Windows OS Intercepts System Shortcuts (`Win+Space`, `Alt+Tab`, `Alt+Space`, `Win`) Before WebView2
- Phase 4 of `docs/orchardpane_ai_agent_playbook.md` specified a native Windows Low-Level Keyboard Hook (`WH_KEYBOARD_LL` via `SetWindowsHookExW`), **but it was never implemented**!
- Without `WH_KEYBOARD_LL`:
  - Pressing `Alt + Tab` switches Windows apps locally instead of switching remote apps (`⌘ + Tab`).
  - Pressing `Win + Space` switches the Windows IME language bar locally.
  - Pressing `Alt + Space` opens the native Windows window title-bar context menu and steals focus from `<canvas>`.
  - Pressing `MetaLeft` (`Win` key, which `MacInputBridge` maps to `CONTROL_L` when `swap_ctrl_and_cmd` is true!) opens the Windows Start Menu and steals focus from OrchardPane!

### Defect 4: Stuck Modifier Keys on Device Swap (`Ctrl + \``), Window Blur, and Shifted Key Release
1. **`Ctrl + \`` Stuck Command Key**:
   - In `MacViewport.tsx` (L134), when the user presses `ControlLeft` (before pressing `` ` ``), `handleKeyDown` immediately sends `MAC_COMMAND_L (down: true)` to `mac-1`.
   - Next, the user presses `Backquote` (`` ` ``). `App.tsx` (L48) intercepts `e.ctrlKey && e.code === "Backquote"` and changes `activeMacId` to `mac-2`.
   - When the user releases `ControlLeft`, `handleKeyUp` sends `MAC_COMMAND_L (down: false)` to **`mac-2`**, leaving `Command (⌘)` **permanently held down on `mac-1`**! Every subsequent click or key on `mac-1` acts as `⌘+Click` or `⌘+Key`!
2. **Shift/Modifier Release Keysym Mismatch**:
   - In `MacViewport.tsx` (L138): `const ch = e.key.length === 1 ? e.key : null;`
   - If the user presses `Shift`, then presses `a` (`e.key === "A"`, sending keysym `0x41` down), then releases `Shift`, then releases `a` (`e.key === "a"`, sending keysym `0x61` up), keysym `0x41` (`'A'`) **never receives a key-up event**!
   - Similarly, on macOS or when `Ctrl`/`Alt` is held, `e.key` can change between `keydown` and `keyup`, or when `Ctrl+C` is pressed in `Mac ⌘ Swap` mode, `ControlLeft` is mapped to `⌘ (0xFFE7)`, and `'c'` must always be sent as lowercase `'c'` (`0x63`) unless `Shift` is held.

### Defect 5: Incomplete Keymap (`crates/mac-input-bridge/src/keymap.rs`)
- `map_special_dom_code` only maps 28 keys. Keys with `e.key.length > 1` such as `CapsLock`, `ContextMenu`, `Insert`, `PrintScreen`, `ScrollLock`, `Pause`, `NumLock`, `F13..F20`, and numpad navigation keys return `None` and are completely dead.
- Furthermore, when `dom_code` is a letter/digit/symbol (`KeyA`..`KeyZ`, `Digit0`..`Digit9`, `Minus`, `Equal`, `BracketLeft`, etc.) while `Alt` (`Option ⌥`) is held, relying on `key_char` can send dead-key or OS-localized characters instead of the physical key expected by the remote OS shortcut handler.

### Defect 6: Broken Scroll Inertia Loop (`src-tauri/src/main.rs` L103–131)
- `send_wheel_event` pushes a wheel delta into `MacInputBridge::push_wheel_impulse` and calls `step_inertia()` **only once per wheel event** instead of running a continuous 120Hz background decay ticker.
- Residual velocity remains trapped in `scroll_velocity_x/y` indefinitely, causing the first wheel notch in the opposite direction to move backward!

---

## 3. Step-by-Step Implementation Plan

### Step 1: Stateful Key Tracker & Complete Keymap in `crates/mac-input-bridge`
1. Expand [`crates/mac-input-bridge/src/keymap.rs`](../../../crates/mac-input-bridge/src/keymap.rs) to include:
   - `CAPS_LOCK (0xFFE5)`, `NUM_LOCK (0xFF7F)`, `SCROLL_LOCK (0xFF14)`, `INSERT (0xFF63)`, `PRINT (0xFF61)`, `PAUSE (0xFF13)`, `MENU (0xFF67)`, `F13 (0xFFCA)`..`F20 (0xFFD1)`.
   - Physical `dom_code` fallback table (`KeyA`..`KeyZ` → `'a'..'z'` or `'A'..'Z'` based on tracked `Shift` state; `Digit0`..`Digit9`, punctuation codes) so shortcuts like `⌘+C`, `⌘+V`, `⌘+Space`, `⌘+[` work reliably regardless of local IME/dead-key state.
2. Make `MacInputBridge` stateful with active key tracking:
   ```rust
   pub struct MacInputBridge {
       pub config: MacInputConfig,
       /// Maps physical DOM `code` (e.g. "KeyA", "ControlLeft") -> exact `keysym` sent on keydown
       pressed_keys: HashMap<String, u32>,
       scroll_velocity_y: f32,
       scroll_velocity_x: f32,
   }
   ```
   - **On `down == true`**: Compute `keysym`, insert `(dom_code.to_string(), keysym)` into `pressed_keys`, and return `keysym`.
   - **On `down == false`**: Remove `dom_code` from `pressed_keys` and return the **exact `keysym` that was sent on `keydown`** (falling back to `translate_windows_key` only if not found). This completely eliminates stuck keys caused by toggling `Mac ⌘ Swap` or releasing `Shift` before a letter key!
   - Add `pub fn drain_pressed_keys(&mut self) -> Vec<KeyAction>` which drains `pressed_keys` and returns `KeyAction { down: false, keysym }` for every currently held key.

### Step 2: Fix Gesture Timing & Add Cross-Platform System Gestures (`src-tauri` + `mac-input-bridge`)
1. Expand `SystemGesture` (renaming or aliasing `MacSystemGesture`) to support both **macOS** and **Windows/Linux** system shortcuts:
   - **macOS**:
     - `MissionControl` (`CONTROL_L + UP`)
     - `AppExpose` (`CONTROL_L + DOWN`)
     - `ShowDesktop` (`F11` or `FN + F11`)
     - `SpaceLeft` (`CONTROL_L + LEFT`)
     - `SpaceRight` (`CONTROL_L + RIGHT`)
     - `Spotlight` (`MAC_COMMAND_L + SPACE`)
     - `ScreenshotArea` (`MAC_COMMAND_L + SHIFT_L + '4'`)
     - `LockScreen` (`MAC_COMMAND_L + CONTROL_L + 'q'`)
     - `AppSwitcherNext` (`MAC_COMMAND_L + TAB`)
     - `ForceQuit` (`MAC_COMMAND_L + MAC_OPTION_L + ESCAPE`)
   - **Windows / Linux**:
     - `CtrlAltDel` (`CONTROL_L + ALT_L + DELETE`)
     - `WinTaskView` (`SUPER_L + TAB`)
     - `WinSearch` (`SUPER_L + 's'`)
     - `WinShowDesktop` (`SUPER_L + 'd'`)
     - `WinLock` (`SUPER_L + 'l'`)
2. **Add Paced Asynchronous Chord Execution in `src-tauri/src/session.rs` (`SessionCommand::ExecuteChord`)**:
   - Instead of bursting all key events in 0ms in `main.rs`, add `SessionCommand::ExecuteChord(Vec<KeyAction>)` handled inside `session.rs`:
     1. First release any conflicting modifiers or send modifier `down` events.
     2. `tokio::time::sleep(Duration::from_millis(18)).await;` after modifier `down` events so macOS `screensharingd` / Windows `SendInput` latches the modifier flags.
     3. Send main key `down`, wait `Duration::from_millis(22)`, send main key `up`.
     4. Wait `Duration::from_millis(12)`, then send modifier `up` events in reverse order.
3. **Implement QEMU Extended Key Event (`-258`) Support in `crates/rfb-protocol`**:
   - When the server advertises `Encoding::QemuExtendedKeyEvent (-258)`, send client message type `255` (sub-type `0` QEMU Key Event) with both the `keysym` and the raw USB/XT hardware scancode so system-level shortcuts work identically to a physical USB keyboard.

### Step 3: Implement Native Windows Low-Level Keyboard Hook (`WH_KEYBOARD_LL`)
1. Add `[target.'cfg(target_os = "windows")'.dependencies] windows-sys = { version = "0.59", features = ["Win32_UI_WindowsAndMessaging", "Win32_UI_Input_KeyboardAndMouse", "Win32_Foundation"] }` to `src-tauri/Cargo.toml`.
2. Create `src-tauri/src/win_keyboard_hook.rs`:
   - Install `SetWindowsHookExW(WH_KEYBOARD_LL, ...)` on a dedicated lightweight thread with a Win32 message pump.
   - Maintain an `AtomicBool` (`VIEWPORT_CAPTURE_ACTIVE`) updated via a Tauri command `set_viewport_capture_active(active: bool)` whenever the OrchardPane window AND remote viewport canvas are focused.
   - When `VIEWPORT_CAPTURE_ACTIVE == true`, intercept and swallow (`return 1` from hook proc) OS-hijacked chords before Windows handles them, forwarding them to the active session:
     - `Alt + Tab` → `AppSwitcherNext` (`⌘ + Tab` on macOS, `Alt + Tab` on Windows/Linux remote)
     - `Win + Space` or `Alt + Space` → `Spotlight` (`⌘ + Space` on macOS, `Win + S` on Windows remote)
     - `Ctrl + Win + Left/Right` → `SpaceLeft` / `SpaceRight`
     - Standalone `VK_LWIN` / `VK_RWIN` tap suppression so pressing `Win` as a modifier does not pop open the local Windows Start Menu.
   - Always pass through emergency local escape chords: `Ctrl + Alt + Del` (cannot be hooked by OS design) and `Ctrl + Shift + Esc` / `F11` (or `Right Ctrl + Backquote` to release capture).

### Step 4: Fix Focus Management, Blur Auto-Release & Device Swap in `ui/`
1. **Prevent Header Toolbar Buttons from Stealing Canvas Focus (`ui/src/App.tsx`)**:
   - Add `onMouseDown={(e) => e.preventDefault()}` to every toolbar button in `<header>` (`Mac ⌘ Swap`, `Edge Portal`, `Mission Control`, `Spotlight`, etc.), AND after invoking `triggerGesture`, explicitly call `viewportCanvasRef.current?.focus()`.
2. **Auto-Focus `<canvas>` on Connect & Peer Switch (`ui/src/components/MacViewport.tsx`)**:
   - Add a `useEffect(() => { if (connected) canvasRef.current?.focus(); }, [connected, macId])` hook so the viewport immediately receives keyboard focus upon connection or when switching peers via `Ctrl + \`` or sidebar click.
3. **Flush Held Keys on Blur & Before Device Swap**:
   - Add a Tauri command `release_all_keys(mac_id: String)` that calls `input_bridge.drain_pressed_keys()` and sends key-up events to `mac_id`.
   - Call `release_all_keys(activeMac.id)` in:
     - `<canvas onBlur={() => invoke("release_all_keys", { macId })} />`
     - `window.addEventListener("blur", ...)`
     - Inside the `Ctrl + \`` handler **before** changing `activeMacId` to the next peer!
     - Inside `toggleTerminalMode` before flipping `swap_ctrl_and_cmd`!

### Step 5: Wire 120Hz Smooth Scroll Inertia Ticker
1. Instead of calling `step_inertia()` only inside `send_wheel_event`, run an `8ms` (`120Hz`) interval inside the active session writer loop (or `AppState` ticker) when `scroll_velocity_x.abs() > 0.4 || scroll_velocity_y.abs() > 0.4`.
2. Normalize browser `WheelEvent.deltaY` (`deltaMode === 0` pixel wheel vs `120` line notch) so a standard Windows mouse wheel notch produces smooth 1–3 step pulses rather than saturating at 8 steps and storing stale velocity.

---

## 4. Unit Tests & Verification Criteria
1. **Unit Tests in `crates/mac-input-bridge/src/lib.rs`**:
   - `test_ctrl_cmd_swap_and_right_ctrl_terminal_passthrough`: Verify `ControlLeft` → `0xFFE7` (`⌘`), `ControlRight` → `0xFFE4` (`⌃`), `AltLeft` → `0xFFE9` (`⌥`).
   - `test_keyup_returns_exact_keydown_keysym_after_shift_release`: Press `ShiftLeft`, press `KeyA` (`'A'`), release `ShiftLeft`, release `KeyA` → assert `KeyA` keyup emits `'A'` (`0x41`), not `'a'` (`0x61`).
   - `test_drain_pressed_keys_on_blur_or_peer_switch`: Press `ControlLeft` and `KeyC`, call `drain_pressed_keys()`, assert both receive `down: false`.
2. **Acceptance Checklist**:
   - [ ] Clicking `Spotlight (⌘Space)` in the toolbar opens Spotlight on the remote Mac AND the user can immediately type their search query without clicking the canvas first.
   - [ ] Pressing `Ctrl+C`, `Ctrl+V`, `Ctrl+Z`, `Ctrl+A`, `Ctrl+Space` inside the viewport with `Mac ⌘ Swap: ON` reliably executes `⌘+C`, `⌘+V`, `⌘+Z`, `⌘+A`, `⌘+Space` on macOS.
   - [ ] Pressing `Ctrl + \`` swaps active devices after cleanly releasing `ControlLeft`/`⌘` on the previous device—zero stuck modifier keys.
   - [ ] Mission Control (`⌃↑`), App Exposé (`⌃↓`), and Space Left/Right (`⌃←`/`⌃→`) reliably trigger on macOS Sonoma/Sequoia thanks to the 18–22ms inter-key chord pacing.
