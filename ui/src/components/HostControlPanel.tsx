import { useState, useEffect, useCallback } from "react";
import type { DisplayInfo, HostAddressInfo, HostStatus, TrustedDeviceInfo } from "../types/ipc";
import { ipc, onIpcEvent, warnOnReject } from "../lib/ipc";
import { useConsoleCopy } from "../design/consoleCopy";
import { MonitorIcon } from "../design/icons";
import { currentPlatform } from "../design/platform";

export function HostControlPanel() {
  const c = useConsoleCopy();
  const [status, setStatus] = useState<HostStatus | null>(null);
  const [displays, setDisplays] = useState<DisplayInfo[]>([]);
  const [addresses, setAddresses] = useState<HostAddressInfo[]>([]);
  const [trustedDevices, setTrustedDevices] = useState<TrustedDeviceInfo[]>([]);
  const [displayId, setDisplayId] = useState(0);
  const [viewOnly, setViewOnly] = useState(true);
  const [authMode, setAuthMode] = useState<"Device" | "PairingCode">("Device");
  const [preset, setPreset] = useState<"desk" | "game">("desk");
  const [busy, setBusy] = useState(false);
  const [loaded, setLoaded] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [copied, setCopied] = useState<"code" | "link" | null>(null);
  const running = status?.is_hosting ?? false;
  const supported = currentPlatform === "windows";
  const refresh = useCallback(async () => {
    const result = await ipc("get_host_status");
    setStatus(result);
    const devices = await ipc("list_device_trust").catch(() => [] as TrustedDeviceInfo[]);
    setTrustedDevices(devices);
  }, []);
  useEffect(() => {
    if (!supported) return;
    let cancelled = false;
    Promise.all([
      ipc("get_host_status"),
      ipc("list_local_displays"),
      ipc("get_host_addresses"),
      ipc("list_device_trust").catch(() => [] as TrustedDeviceInfo[]),
    ])
      .then(([state, screens, addrs, devices]) => {
        if (cancelled) return;
        setStatus(state);
        setDisplays(screens);
        setAddresses(addrs);
        setTrustedDevices(devices);
        setDisplayId(screens.find((d) => d.is_primary)?.id ?? screens[0]?.id ?? 0);
      })
      .catch((err: unknown) => {
        if (!cancelled) setError(String(err));
      })
      .finally(() => {
        if (!cancelled) setLoaded(true);
      });
    const listeners = ["host-started", "host-stopped"] as const;
    const subscriptions = listeners.map((name) =>
      onIpcEvent(name, () => {
        void refresh().catch(warnOnReject("refresh host status"));
      }),
    );
    return () => {
      cancelled = true;
      subscriptions.forEach((subscription) => {
        void subscription.then((fn) => fn()).catch(warnOnReject("unlisten host status"));
      });
    };
  }, [refresh, supported]);
  async function toggle() {
    if (busy) return;
    setBusy(true);
    setError(null);
    try {
      if (running) {
        await ipc("stop_hosting");
        setStatus(null);
      } else
        setStatus(
          await ipc("start_hosting", {
            req: {
              display_id: displayId,
              auth_mode: authMode,
              port: 5901,
              default_view_only: viewOnly,
              mode: preset,
              fps: preset === "game" ? 120 : 60,
              bitrate_kbps: preset === "game" ? 80000 : 50000,
            },
          }),
        );
    } catch (err: unknown) {
      setError(String(err));
    } finally {
      setBusy(false);
    }
  }
  async function copy(kind: "code" | "link") {
    const code = status?.pairing_code;
    if (!code) return;
    const address =
      addresses.find((a) => !a.is_vpn_or_tailscale && !a.ip.startsWith("127."))?.ip ??
      addresses.find((a) => !a.ip.startsWith("127."))?.ip;
    if (kind === "link" && !address) {
      setError(c.noAddress);
      return;
    }
    try {
      await navigator.clipboard.writeText(
        kind === "code"
          ? code
          : "orchardpane://" +
              address +
              ":" +
              (status?.bound_port || 5901) +
              "?code=" +
              encodeURIComponent(code),
      );
      setCopied(kind);
    } catch (err: unknown) {
      console.warn("Copy failed", err);
      setError(c.copiedError);
    }
  }
  async function openDevicePairing() {
    try {
      setError(null);
      setStatus(await ipc("open_host_device_pairing"));
    } catch (err: unknown) {
      setError(String(err));
    }
  }
  async function closeDevicePairing() {
    try {
      setError(null);
      setStatus(await ipc("close_host_device_pairing"));
    } catch (err: unknown) {
      setError(String(err));
    }
  }
  async function revokeTrustedDevice(device: TrustedDeviceInfo) {
    if (!window.confirm(`Revoke ${device.name}? It will need to pair again.`)) return;
    try {
      await ipc("revoke_device", { publicKey: device.publicKey });
      await refresh();
    } catch (err: unknown) {
      setError(String(err));
    }
  }
  return (
    <aside className="local-workspace" aria-labelledby="local-heading">
      <h2 id="local-heading">{c.local}</h2>
      <div className="local-identity">
        <MonitorIcon size={46} />
        <div>
          <h3>
            {currentPlatform === "windows"
              ? "Windows PC"
              : currentPlatform === "macos"
                ? "Mac"
                : "OrchardPane"}
          </h3>
          <p>{currentPlatform === "web" ? c.unavailable : currentPlatform}</p>
        </div>
      </div>
      <section className="sharing-section">
        <h3>{c.sharing}</h3>
        <p className="sharing-state" role="status">
          <i className={running ? "live-dot" : ""} />
          {running ? c.sharingOn : c.sharingOff}
        </p>
      </section>
      {error && (
        <div className="inline-error" role="alert">
          <p>{error}</p>
          {!running && (
            <button
              onClick={() => {
                setError(null);
                void Promise.all([refresh(), ipc("list_local_displays"), ipc("get_host_addresses")])
                  .then(([, screens, addrs]) => {
                    setDisplays(screens);
                    setAddresses(addrs);
                    setDisplayId(screens.find((d) => d.is_primary)?.id ?? screens[0]?.id ?? 0);
                  })
                  .catch((err: unknown) => setError(String(err)));
              }}
            >
              {c.retry}
            </button>
          )}
        </div>
      )}
      {!loaded && supported && <p role="status">{c.loading}</p>}
      <fieldset disabled={running || busy || !supported} className="sharing-fields">
        <label htmlFor="share-display">{c.display}</label>
        <select
          id="share-display"
          value={displayId}
          onChange={(e) => setDisplayId(Number(e.target.value))}
        >
          {displays.length === 0 && <option value={displayId}>{c.noDisplay}</option>}
          {displays.map((d) => (
            <option key={d.id} value={d.id}>
              {d.name} · {d.width} × {d.height}
            </option>
          ))}
        </select>
        <div className="access-group">
          <span id="access-label">{c.access}</span>
          <div className="segmented" role="group" aria-labelledby="access-label">
            <button type="button" aria-pressed={viewOnly} onClick={() => setViewOnly(true)}>
              {c.viewOnly}
            </button>
            <button type="button" aria-pressed={!viewOnly} onClick={() => setViewOnly(false)}>
              {c.control}
            </button>
          </div>
          <p>{viewOnly ? c.viewHint : c.controlHint}</p>
        </div>
        <div className="access-group">
          <span id="auth-label">Who can connect</span>
          <div className="segmented" role="group" aria-labelledby="auth-label">
            <button
              type="button"
              aria-pressed={authMode === "Device"}
              onClick={() => setAuthMode("Device")}
            >
              Paired devices
            </button>
            <button
              type="button"
              aria-pressed={authMode === "PairingCode"}
              onClick={() => setAuthMode("PairingCode")}
            >
              Long code + devices
            </button>
          </div>
          <p>
            {authMode === "Device"
              ? "Only devices you add by comparing a code can connect."
              : "Paired devices connect directly; older viewers can still use the long code."}
          </p>
        </div>
        <details className="stream-options">
          <summary>{c.advanced}</summary>
          <label htmlFor="stream-preset">{c.advanced}</label>
          <select
            id="stream-preset"
            value={preset}
            onChange={(e) => setPreset(e.target.value === "game" ? "game" : "desk")}
          >
            <option value="desk">{c.desk}</option>
            <option value="game">{c.game}</option>
          </select>
        </details>
      </fieldset>
      {running && status?.auth_mode === "PairingCode" && (
        <section className="pairing-section">
          <h3>{c.code}</h3>
          <output className="pairing-code">{status?.pairing_code}</output>
          <div className="pairing-actions">
            <button onClick={() => void copy("code")}>
              {copied === "code" ? c.copied : c.copyCode}
            </button>
            <button disabled={addresses.length === 0} onClick={() => void copy("link")}>
              {copied === "link" ? c.copied : c.copyLink}
            </button>
          </div>
        </section>
      )}
      {running && (
        <section className="pairing-section">
          <h3>Trusted devices</h3>
          <p className="sharing-state" role="status">
            <i className={status?.device_pairing_open ? "live-dot" : ""} />
            {trustedDevices.length} paired
            {status?.device_pairing_open ? " · pairing open for 2 minutes" : ""}
          </p>
          {trustedDevices.length > 0 && (
            <ul
              style={{
                listStyle: "none",
                padding: 0,
                margin: "8px 0",
                display: "flex",
                flexDirection: "column",
                gap: 6,
              }}
            >
              {trustedDevices.map((device) => (
                <li
                  key={device.publicKey.join(",")}
                  style={{ display: "flex", alignItems: "center", gap: 8, fontSize: 12 }}
                >
                  <span style={{ flex: 1 }}>
                    {device.name}
                    {device.introduced ? " · added by a device" : ""}
                    {!device.control ? " · view only" : ""}
                  </span>
                  <button type="button" onClick={() => void revokeTrustedDevice(device)}>
                    Revoke
                  </button>
                </li>
              ))}
            </ul>
          )}
          <div className="pairing-actions">
            <button onClick={() => void openDevicePairing()}>
              {status?.device_pairing_open
                ? "Keep pairing open"
                : "Add a device by comparing a code"}
            </button>
            {status?.device_pairing_open && (
              <button onClick={() => void closeDevicePairing()}>Stop pairing</button>
            )}
          </div>
        </section>
      )}
      <button
        className={running ? "danger sharing-action" : "primary sharing-action"}
        disabled={busy || (!running && (!supported || !loaded || displays.length === 0))}
        onClick={() => void toggle()}
      >
        {busy ? c.working : running ? c.stop : c.start}
      </button>
      {!supported && <p className="support-note">{c.unavailable}</p>}
    </aside>
  );
}
