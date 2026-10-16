# Task 03: LAN Discovery Deduplication & Self-Connection Loopback ("Mirror Effect") Guard

## 1. Objective
Fix **BUG-02** by:
1. Eliminating duplicate devices returned when clicking **"Scan LAN"** (caused by mDNS IPv6/multi-interface resolution colliding with the `/24` IPv4 subnet sweep and UI state replacement).
2. Filtering out all local machine IP addresses (`127.0.0.1`, `::1`, primary LAN IPv4/IPv6, and virtual adapters like WSL/Hyper-V/Docker/VPN) during LAN scanning so the user's own Windows PC never appears as a remote target.
3. Implementing a strict **Self-Connection Loopback Guard** in both discovery and connection handshake so connecting to the local machine is blocked by default—preventing the infinite recursive **Mirror Effect ("Hall of Mirrors")** and input feedback loop.

---

## 2. Root-Cause Analysis (BUG-02)

### 2.1 Why "Scan LAN" Produces Duplicate Devices
In [`crates/bonjour-discovery/src/lib.rs`](../../../crates/bonjour-discovery/src/lib.rs):
1. **mDNS Picks Arbitrary First Address (Often IPv6 or Secondary NIC)**:
   ```rust
   // Lines 32-48
   if let ServiceEvent::ServiceResolved(info) = event {
       if let Some(ip) = info.get_addresses().iter().next() {
           let ip_str = ip.to_string();
           ...
           by_ip.insert(ip_str.clone(), DiscoveredMac { ... });
       }
   }
   ```
   `info.get_addresses()` returns a `HashSet<IpAddr>` (or `ScopedIp` in `mdns-sd`) with non-deterministic iteration order. When a device advertises both IPv6 (`fe80::...` or `fd00::...`) and IPv4 (`192.168.1.50`), `.iter().next()` frequently selects the IPv6 address and inserts it into `by_ip` under `"fe80::..."`.
2. **Subnet `/24` Sweep Always Probes IPv4 and Inserts a Second Entry**:
   ```rust
   // Lines 58-83
   for host_byte in 1..=254u8 {
       let ip = format!("{}.{}", prefix, host_byte);
       if by_ip.contains_key(&ip) {
           continue;
       }
       ...
   ```
   Because `by_ip` only contains the IPv6 key (or a secondary interface IP) from mDNS, `by_ip.contains_key("192.168.1.50")` evaluates to `false`! The `/24` sweep then probes `192.168.1.50:5900` and inserts a **second** `DiscoveredMac` for the exact same physical machine—one named `"MyMac._rfb._tcp.local."` and another named `"macOS Screen Sharing (192.168.1.50)"`!
3. **Multiple `ServiceResolved` Events & `. _rfb._tcp.local.` Raw Suffix**:
   - `info.get_fullname()` returns `"DeviceName._rfb._tcp.local."` instead of stripping the service suffix, whereas the `/24` sweep generates `"RFB Server (192.168.1.x)"`.
   - Multi-homed hosts (e.g., Wi-Fi + Ethernet active simultaneously on a Mac or PC) have two IPv4 addresses on the same `/24` subnet (`192.168.1.50` and `192.168.1.51`), so `by_ip` treats them as two separate machines even though mDNS reports the exact same `hostname` (`my-mac.local`).
4. **Frontend Overwrites State & Mismatches IDs (`ui/src/App.tsx` L68–79)**:
   - `handleScanLan` generates transient IDs (`mac-lan-1`, `mac-lan-2`) and calls `setMacs(mapped)`, wiping out any manually added or currently connected devices, or creating duplicates when a user later connects by hostname vs IP.

### 2.2 Why the User's Own Windows PC Appears & Causes the "Mirror Effect" Bug
In [`crates/bonjour-discovery/src/lib.rs`](../../../crates/bonjour-discovery/src/lib.rs) (L56–84) and [`orchardpane_standalone.py`](../../../orchardpane_standalone.py) (L497–521):
1. `detect_local_ipv4_prefix()` binds a UDP socket to `8.8.8.8:80` to find the local `.a.b.c` prefix, **discarding the local machine's fourth octet (`octets[3]`)**!
2. The loop `for host_byte in 1..=254u8` probes **every IP in the subnet including the local Windows PC's own IP**!
3. If the user's Windows PC has port `5900` open (e.g., TightVNC Server, UltraVNC, RealVNC, Windows WSL2/Hyper-V port relay, or OrchardPane Host mode), `probe_rfb_banner` connects to the local Windows PC itself (`0.1 ms` RTT) and adds `"RFB Server (<local-windows-ip>)"` to the discovered list!
4. When the user clicks **Connect** on that entry:
   - OrchardPane connects to the local Windows PC's VNC server.
   - The local VNC server captures the Windows desktop—which contains the OrchardPane window itself—and sends it to OrchardPane.
   - OrchardPane draws that frame inside `<canvas>`, which the local VNC server immediately captures again 16ms later, creating the infinite **Hall of Mirrors ("Mirror Effect")** visual recursion AND injecting the user's mouse movements back into the local cursor!

---

## 3. Architectural Solution

```mermaid
flowchart LR
    subgraph LocalFilter["1. Local Interface Enumerator"]
        IF["Enumerate All Local NIC IPs (IPv4 + IPv6 + Loopback + Local Hostname)"]
    end

    subgraph Sources["2. Concurrent Discovery Sources"]
        MDNS["mDNS Browse (_rfb._tcp.local. & _orchardpane._tcp.local.)"]
        SWEEP["Bounded Semaphore /24 IPv4 Banner Prober (:5900)"]
    end

    subgraph Dedup["3. Canonical Peer Deduplicator"]
        NORM["Prefer IPv4 over Link-Local IPv6\nStrip ._rfb._tcp.local. Suffix\nGroup by Canonical Hostname or Primary IP"]
    end

    subgraph Guard["4. Self-Connection Loopback Guard"]
        CHECK["Reject if Target IP ∈ Local NIC IPs\n(Unless allow_loopback_debug = true)"]
    end

    IF --> MDNS
    IF --> SWEEP
    MDNS --> NORM
    SWEEP --> NORM
    NORM --> CHECK
```

---

## 4. Step-by-Step Implementation Plan

### Step 1: Enumerate All Local IP Addresses & Hostnames (`crates/bonjour-discovery`)
1. Add `if-addrs = "0.13"` (or `local-ip-address = "0.6"`) to `crates/bonjour-discovery/Cargo.toml` (and workspace dependencies).
2. Create `pub fn get_local_ip_set() -> HashSet<IpAddr>` in `crates/bonjour-discovery/src/lib.rs`:
   - Collect all IPv4 and IPv6 addresses across all active network interfaces (`if_addrs::get_if_addrs()`), plus `IpAddr::V4(Ipv4Addr::LOCALHOST)` (`127.0.0.1`), `IpAddr::V6(Ipv6Addr::LOCALHOST)` (`::1`), and the primary outbound interface IP from `UdpSocket::connect("8.8.8.8:80")`.
   - Also expose `pub fn is_local_address(host: &str) -> bool` that checks if `host` is `"localhost"`, `"127.0.0.1"`, `"::1"`, matches the local machine's `hostname`, or resolves to any `IpAddr` in `get_local_ip_set()`.

### Step 2: Fix mDNS Address Selection & Deduplication in `crates/bonjour-discovery/src/lib.rs`
1. **Exclude Local Machine in Both mDNS and `/24` Sweep**:
   - In the mDNS `ServiceResolved(info)` handler: if any address in `info.get_addresses()` is in `local_ips`, skip the service completely!
   - In the `/24` sweep (`for host_byte in 1..=254u8`): parse `ip` as `IpAddr`; if `local_ips.contains(&ip_addr)`, `continue;` immediately without probing!
2. **Prefer Routable IPv4 over IPv6 in mDNS**:
   - Instead of `info.get_addresses().iter().next()`, collect all addresses for the resolved service and sort/select the preferred address:
     1. First choice: non-loopback, non-link-local IPv4 (`192.168.x.x`, `10.x.x.x`, `172.16-31.x.x`).
     2. Second choice: global/ULA IPv6 (`!ip.is_unicast_link_local()`).
     3. Also record **all** resolved IPs (`all_ips: Vec<IpAddr>`) associated with that mDNS service instance!
3. **Mark All Resolved IPs of an mDNS Host as Seen Before Running the `/24` Sweep**:
   - Maintain `seen_ips: HashSet<IpAddr>` containing **every** IPv4 and IPv6 address reported by `info.get_addresses()` for each mDNS service, plus a `by_hostname: HashMap<String, DiscoveredPeer>` map keyed by normalized lowercase hostname (or instance name if hostname is empty).
   - If a multi-homed host (Wi-Fi + Ethernet) resolves twice via mDNS or once via mDNS and once via `/24` sweep, merge its alternative IPs into `DiscoveredPeer.alternate_ips` and keep the entry with the lowest `rtt_ms` and richest metadata (mDNS human-readable instance name beats generic `"RFB Server (192.168.1.x)"`).
4. **Clean Display Names**:
   - Strip `. _rfb._tcp.local.` and `._orchardpane._tcp.local.` suffixes from `info.get_fullname()`:
     ```rust
     let clean_name = info
         .get_fullname()
         .trim_end_matches('.')
         .trim_end_matches("_rfb._tcp.local")
         .trim_end_matches("_orchardpane._tcp.local")
         .trim_end_matches('.')
         .to_string();
     ```
5. **Bound Subnet Prober Concurrency**:
   - Instead of spawning 254 unbounded simultaneous TCP connection attempts at once (which can trigger router ARP storms or OS half-open socket limits on Windows), wrap the `/24` sweep in a `tokio::sync::Semaphore::new(48)`.

### Step 3: Merge Discovered Peers Safely in `ui/src/App.tsx`
In `handleScanLan` ([`ui/src/App.tsx`](../../../ui/src/App.tsx) L63–85):
1. Do **not** blindly overwrite `peers` with `setPeers(mapped)` using index-based IDs (`mac-lan-1`).
2. Generate a deterministic peer ID from canonical identity (`peer-${d.hostname || d.ip}:${d.port}`).
3. Merge discovered peers with existing `peers` state:
   - If an existing peer matches by `id`, `host === d.ip`, `host === d.hostname`, or `d.alternate_ips?.includes(peer.host)`, update its `rttMs`, `osKind`, and `host` while preserving its `connected` state, custom user `name`, and saved credentials!
   - Append genuinely new discovered peers without duplicating existing cards.

### Step 4: Enforce Self-Connection Loopback Guard in `connect_mac` / `connect_peer`
1. In [`src-tauri/src/main.rs`](../../../src-tauri/src/main.rs) (`connect_mac` / `connect_peer`) and [`crates/rfb-protocol/src/lib.rs`](../../../crates/rfb-protocol/src/lib.rs) (`connect_split`):
   - Before or immediately after `TcpStream::connect(&addr)`:
   - Check `stream.local_addr()?.ip() == stream.peer_addr()?.ip()` OR `bonjour_discovery::is_local_address(&host)`.
   - Return a clear, actionable error:
     `RfbError::SelfConnectionBlocked("Refusing to connect to this machine's own display (192.168.x.x) to prevent an infinite screen-mirroring loop.")`
2. Also apply the exact same local-IP exclusion in [`orchardpane_standalone.py`](../../../orchardpane_standalone.py) (`scan_lan_for_macs` L497: `if ip == local_ip: continue`).

---

## 5. Unit Tests & Verification Criteria
1. **Unit Tests in `crates/bonjour-discovery/src/lib.rs`**:
   - `test_local_ip_set_contains_loopback_and_primary_nic`: Verify `127.0.0.1`, `::1`, and the primary LAN IPv4 address are detected as local.
   - `test_deduplicate_mdns_ipv6_and_subnet_ipv4`: Simulate an mDNS service reporting `[fe80::1, 192.168.1.42]` alongside a `/24` sweep result for `192.168.1.42`, and assert that exactly **1** `DiscoveredPeer` is returned with `ip == "192.168.1.42"` and the clean mDNS instance name.
   - `test_multi_homed_host_deduplication`: Simulate a host reachable on both `192.168.1.42` (Ethernet, `0.4ms`) and `192.168.1.43` (Wi-Fi, `2.1ms`) sharing the same mDNS hostname, and assert only 1 entry is returned with primary IP `192.168.1.42`.
2. **Acceptance Checklist**:
   - [ ] Clicking **"Scan LAN"** repeatedly never duplicates any device in the sidebar.
   - [ ] The local Windows PC never appears in the **"Scan LAN"** results even when a VNC server is running locally on `:5900`.
   - [ ] Manually entering `127.0.0.1`, `localhost`, or the local PC's LAN IP in `ConnectModal` is blocked with a clear warning explaining the self-connection mirror protection.
