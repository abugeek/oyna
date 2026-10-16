# Task 02: Device State Persistence, OS Keychain & UI Dehardcoding

## 1. Objective
Fix **BUG-01** by removing the two fake hardcoded startup devices (`Mac Mini #1` and `Mac Mini #2`), eliminating the crash risk when the device list is empty, replacing all hardcoded `"Mac Mini"` / macOS-only assumptions across the UI and backend with a unified cross-platform **Peer Device** model (supporting Windows, macOS, Linux, and Generic VNC/OrchardStream hosts), and adding local persistence + native OS Credential Keychain storage.

---

## 2. Root-Cause Analysis (BUG-01)

### 2.1 Hardcoded Fake Startup Devices
In [`ui/src/App.tsx`](../../../ui/src/App.tsx) (L18–40):
```tsx
  const [macs, setMacs] = useState<MacNode[]>([
    {
      id: "mac-mini-1",
      name: "Mac Mini #1 (Primary)",
      host: "mac-mini-1.local",
      port: 5900,
      width: 1920,
      height: 1080,
      rttMs: 0.5,
      connected: false,
    },
    {
      id: "mac-mini-2",
      name: "Mac Mini #2 (Secondary)",
      host: "mac-mini-2.local",
      port: 5900,
      width: 1920,
      height: 1080,
      rttMs: 0.6,
      connected: false,
    },
  ]);
  const [activeMacId, setActiveMacId] = useState<string>("mac-mini-1");
```
Because `mac-mini-1.local` and `mac-mini-2.local` are hardcoded placeholders with fake `0.5 ms` / `0.6 ms` RTT values, any user opening the app sees two devices that do not exist on their network and fail to connect.

### 2.2 Null-Safety Crash When `macs` Array Is Empty
In [`ui/src/App.tsx`](../../../ui/src/App.tsx) (L61):
```tsx
const activeMac = macs.find((m) => m.id === activeMacId) ?? macs[0];
```
If `macs` is initialized to `[]` (empty array when no saved devices exist), `activeMac` is `undefined`. However:
- Line 122: `invoke("trigger_mac_gesture", { macId: activeMac.id, gesture })`
- Line 140: `const isActive = mac.id === activeMac.id;`
- Line 200: `<strong>{activeMac.name}</strong> ({activeMac.host}:{activeMac.port})`
- Lines 218–228: `<MacViewport macId={activeMac.id} width={activeMac.width} ... />`
All of these unguarded property accesses throw `TypeError: Cannot read properties of undefined (reading 'id' / 'name')`, crashing the React tree on startup if the hardcoded items are simply deleted without refactoring `activePeer` to `PeerDevice | null`.

### 2.3 Hardcoded `"Mac Mini"` Strings Across the Codebase
Every place below assumes the target machine is a `"Mac Mini"` even when connecting to a Windows PC, Linux workstation, MacBook, iMac, or generic VNC server:
1. **[`ui/src/App.tsx`](../../../ui/src/App.tsx)**:
   - L70: `name: d.instance_name || \`Mac Mini (${d.ip})\``
   - L135: `Press <code>Ctrl + \`</code> to swap active Mac Mini`
   - L182–183: `id: \`mac-mini-${macs.length + 1}\`, name: \`Mac Mini #${macs.length + 1}\``
   - L193: `+ Add Mac Mini by IP / Hostname`
   - L204: `{terminalPassthrough ? "Terminal Ctrl: ON" : "Mac ⌘ Swap: ON"}` (shown even for Windows/Linux targets)
2. **[`ui/src/components/ConnectModal.tsx`](../../../ui/src/components/ConnectModal.tsx)**:
   - L18: `const [name, setName] = useState(initial?.name ?? "Mac Mini");`
   - L19: `const [host, setHost] = useState(initial?.host ?? "192.168.1.100");`
   - L46: `<div ...>Connect Headless Mac Mini</div>`
   - L48: `Enter your macOS account credentials for native Apple Remote Desktop (Security Type 30 DH) login, or leave Username blank for legacy VNC Password auth.`
   - L59: `placeholder="mac-mini-1.local or 192.168.1.50"`
   - L68: `<label ...>macOS Username (for Apple ARD Type 30 Auth)</label>`
   - L73: `<label ...>macOS or VNC Password</label>`
   - L86: `{loading ? "Handshaking RFB 003.889..." : "Connect Mac Mini"}`
3. **[`ui/src/components/MacViewport.tsx`](../../../ui/src/components/MacViewport.tsx)**:
   - L185: `"Disconnected — Click Connect to start macOS Screen Sharing"`
4. **[`src-tauri/tauri.conf.json`](../../../src-tauri/tauri.conf.json)**:
   - L16: `"title": "OrchardPane — Mac Mini Cluster Studio"`
5. **[`orchardpane_standalone.py`](../../../orchardpane_standalone.py)**:
   - L509: `"name": f"Mac Mini ({ip})" if is_apple else f"VNC Host ({ip})"` (should use `macOS Host ({ip})` when Apple, not assume Mac Mini hardware)
   - L531, L554, L557, L561: `"OrchardPane - Standalone Mac Mini Studio"`, `"swap Mac Minis"`, `"Connect Mac Mini (:5900)"`, `"Connect Mac Mini"`.

---

## 3. Target Data Model & UX Design

### 3.1 Unified Cross-Platform `PeerDevice` Domain Model
Replace `MacNode` with an OS-aware `PeerDevice` structure in both Rust and TypeScript:

```typescript
export type PeerOsKind = "macos" | "windows" | "linux" | "unknown";
export type PeerProtocol = "rfb" | "orchard-stream";
export type ConnectionStatus = "disconnected" | "connecting" | "connected" | "reconnecting" | "error";

export interface PeerDevice {
  id: string;                  // Canonical stable UUID or deterministic fingerprint (e.g., "peer-192.168.1.50:5900")
  name: string;                // User-friendly label or remote desktop_name / mDNS instance name
  host: string;                // IP or hostname
  port: number;                // Default 5900 for RFB, 5990 for OrchardStream
  osKind: PeerOsKind;          // Auto-detected from RFB banner / mDNS / ServerInit or user-selected
  protocol: PeerProtocol;
  width: number;
  height: number;
  rttMs: number | null;
  status: ConnectionStatus;
  lastError?: string | null;
  savedUsername?: string | null;
  hasSavedPassword?: boolean;  // Stored securely in OS Credential Manager via `keyring`
  isFavorite?: boolean;
  lastConnectedAt?: number | null;
}
```

### 3.2 OS Auto-Detection Heuristics
When discovering or connecting to a peer:
1. If `is_apple_screen_sharing` is true (`RFB 003.889` banner or Security Type 30 offered) → `osKind = "macos"`.
2. If `ServerInit.desktop_name` or mDNS TXT record contains `"Windows"`, `"TightVNC"`, `"UltraVNC"`, or `"OrchardPane-Win"` → `osKind = "windows"`.
3. If `ServerInit.desktop_name` contains `"Linux"`, `"x11vnc"`, `"TigerVNC"`, `"WayVNC"`, or `"gnome"` → `osKind = "linux"`.
4. Otherwise → `osKind = "unknown"`, allowing the user to override the OS icon/profile in the device settings or `ConnectModal`.

### 3.3 Dynamic Context-Aware Toolbar & Modal Labels
- **Header Toolbar**:
  - When `activePeer.osKind === "macos"`: Show macOS-specific quick actions (`Mac ⌘ Swap`, `Mission Control`, `App Exposé`, `Spotlight`, `Space ◀/▶`, `Screenshot ⌘⇧4`).
  - When `activePeer.osKind === "windows"` or `"linux"` or `"unknown"`: Show universal & Windows/Linux quick actions (`Send Ctrl+Alt+Del`, `Task View (Win+Tab)`, `Search (Win+S)`, `Show Desktop (Win+D)`, `Snipping (Win+Shift+S)`, `Lock Screen (Win+L)`), plus a toggle to still enable modifier remapping if desired.
- **Empty State Onboarding**:
  - When `peers.length === 0`, initialize `peers` to `[]` and `activePeerId` to `null`.
  - Render an interactive empty state inside the main viewport area with:
    1. **"Scan Local Network (LAN)"** primary CTA button.
    2. **"+ Add Remote Device by IP / Hostname"** secondary CTA button.
    3. **"Share This Screen (Host Mode)"** CTA card (linking into Task 07).

---

## 4. Step-by-Step Implementation Plan

### Step 1: Backend Persistent Device Store & OS Credential Keychain (`src-tauri`)
1. Add `keyring = "3"` and `dirs = "5"` (or Tauri's `app.path().app_config_dir()`) to [`src-tauri/Cargo.toml`](../../../src-tauri/Cargo.toml).
2. Create `src-tauri/src/storage.rs`:
   - Persist `Vec<SavedPeerProfile>` as JSON in `<app_config_dir>/peers.json` (never storing plaintext passwords in JSON).
   - Provide `save_peer_credentials(peer_id, username, password)`, `load_peer_credentials(peer_id)`, and `delete_peer_credentials(peer_id)` backed by the native Windows Credential Locker / macOS Keychain / Linux Secret Service via `keyring::Entry::new("dev.orchardpane.app", peer_id)`.
3. Expose Tauri commands in `src-tauri/src/main.rs`:
   - `list_saved_peers() -> Result<Vec<SavedPeerProfile>, String>`
   - `upsert_saved_peer(profile: SavedPeerProfile, password: Option<String>) -> Result<SavedPeerProfile, String>`
   - `remove_saved_peer(peer_id: String) -> Result<(), String>`
   - `get_saved_password(peer_id: String) -> Result<Option<String>, String>`

### Step 2: Dehardcode `ui/src/App.tsx` and Add Empty-State Handling
1. Replace `const [macs, setMacs] = useState<MacNode[]>([...hardcoded...])` with `const [peers, setPeers] = useState<PeerDevice[]>([])` and `const [activePeerId, setActivePeerId] = useState<string | null>(null)`.
2. On mount (`useEffect`), call `invoke<PeerDevice[]>("list_saved_peers")` to populate saved devices. If none exist, keep `peers = []`.
3. Compute `const activePeer = peers.find((p) => p.id === activePeerId) ?? peers[0] ?? null;`.
4. Guard all references to `activePeer`:
   - When `activePeer === null`, render the Empty-State Onboarding view in `<main>` and a clean `"No devices added yet"` prompt in `<aside>`.
   - Update sidebar and button texts:
     - `"Press Ctrl + \` to cycle active device"`
     - `"+ Add Device by IP / Hostname"`
     - Display OS badge icon (`🍎 macOS`, `🪟 Windows`, `🐧 Linux`, `🖥️ Remote Host`) next to each peer card based on `peer.osKind`.
     - Add a delete/remove (`×`) button and edit button on each peer card in the sidebar.

### Step 3: Dehardcode `ui/src/components/ConnectModal.tsx`
1. Change modal title from `"Connect Headless Mac Mini"` to `"Connect to Remote Device"` (or `"Reconnect to {initial.name}"`).
2. Default `name` to `initial?.name ?? ""` (with placeholder `"e.g. Studio Workstation, Living Room PC, Mac Mini"`, auto-filling from `ServerInit.desktop_name` or `host` if left blank) and `host` to `initial?.host ?? ""` (instead of hardcoded `"192.168.1.100"`).
3. Add an optional **Target OS Profile** selector (`Auto-Detect (Recommended)`, `macOS (Apple Screen Sharing / ARD)`, `Windows PC`, `Linux / Generic VNC`).
4. Update credential labels to be inclusive:
   - Username label: `"Username (Required for macOS ARD / OS Login, optional for standard VNC)"`
   - Password label: `"Password / Access PIN"`
   - Add `"Remember credentials in OS Keychain"` checkbox (default checked).
   - Submit button text: `{loading ? "Connecting & Handshaking..." : "Connect"}`

### Step 4: Dehardcode `ui/src/components/MacViewport.tsx`, `tauri.conf.json`, and `orchardpane_standalone.py`
1. Rename or alias `MacViewport` → `RemoteViewport` (keeping file/export clean) and update status bar text when disconnected to:
   `"Disconnected — Click Connect to start remote session"`.
2. Update [`src-tauri/tauri.conf.json`](../../../src-tauri/tauri.conf.json) L16 window title from `"OrchardPane — Mac Mini Cluster Studio"` to `"OrchardPane — Unified Remote Desktop & Screen Sharing Studio"`.
3. Update [`orchardpane_standalone.py`](../../../orchardpane_standalone.py) strings (`L509`, `L531`, `L554`, `L557`, `L561`) to use OS-neutral terminology (`"Connect Remote Host (:5900)"`, `"macOS Host ({ip})"`, `"VNC Host ({ip})"`).

---

## 5. Verification & Acceptance Criteria
- [ ] Launching OrchardPane on a clean profile shows **0 hardcoded fake devices** and renders the Empty-State Onboarding screen without any console errors.
- [ ] Zero occurrences of hardcoded `"Mac Mini"` remain in UI labels, buttons, placeholders, or window titles (verified via `rg -i "Mac Mini" ui/ src-tauri/t*`).
- [ ] Adding a device, connecting, and restarting the app restores the saved device list from `<app_config_dir>/peers.json` and retrieves saved credentials from the OS Keychain.
- [ ] Users can edit or delete any saved or discovered device from the sidebar.
