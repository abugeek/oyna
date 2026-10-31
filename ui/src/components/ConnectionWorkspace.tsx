import { useState } from "react";
import { HostControlPanel } from "./HostControlPanel";
import { DeviceCard } from "./DeviceCard";
import { DeviceTableRow } from "./DeviceTableRow";
import { DeviceToolbar, type DeviceFilter, type ViewMode } from "./DeviceToolbar";
import { MonitorIcon } from "../design/icons";
import { useConsoleCopy } from "../design/consoleCopy";
import type { PeerDevice } from "../types/ipc";
interface Props {
  peers: PeerDevice[];
  scanning: boolean;
  scanError: string | null;
  onScan: () => void;
  onConnect: (peer: PeerDevice) => void;
  onDirectConnect: (address: string) => void;
  onRemove: (id: string) => void;
  onSessions: () => void;
}
export function ConnectionWorkspace({
  peers,
  scanning,
  scanError,
  onScan,
  onConnect,
  onDirectConnect,
  onRemove,
  onSessions,
}: Props) {
  const c = useConsoleCopy();
  const [address, setAddress] = useState("");
  const [filter, setFilter] = useState("");
  const [deviceFilter, setDeviceFilter] = useState<DeviceFilter>("all");
  const [viewMode, setViewMode] = useState<ViewMode>("grid");
  const found = peers.filter((p) => {
    if (deviceFilter === "macos" && p.osKind !== "macos") return false;
    if (deviceFilter === "windows" && p.osKind !== "windows") return false;
    if (deviceFilter === "saved" && !p.saved) return false;
    return (p.name + " " + p.host).toLocaleLowerCase().includes(filter.trim().toLocaleLowerCase());
  });
  const handleConnect = (peer: PeerDevice) => (peer.connected ? onSessions() : onConnect(peer));
  const count = peers.filter((p) => p.connected).length;
  return (
    <div className="connection-page">
      <div className="connection-split">
        <section className="remote-workspace" aria-labelledby="connect-heading">
          <h1 id="connect-heading">{c.title}</h1>
          <p className="page-description">{c.subtitle}</p>
          <form
            className="address-form"
            onSubmit={(e) => {
              e.preventDefault();
              if (address.trim()) onDirectConnect(address.trim());
            }}
          >
            <label htmlFor="remote-address">{c.address}</label>
            <div className="address-row">
              <input
                id="remote-address"
                placeholder={c.addressHint}
                value={address}
                onChange={(e) => setAddress(e.target.value)}
                autoCapitalize="none"
                autoCorrect="off"
                spellCheck={false}
                required
              />
              <button className="primary">{c.connect}</button>
            </div>
          </form>
          <div className="device-section-heading">
            <h2>{c.devices}</h2>
          </div>
          <DeviceToolbar
            searchQuery={filter}
            onSearchChange={setFilter}
            filter={deviceFilter}
            onFilterChange={setDeviceFilter}
            viewMode={viewMode}
            onViewModeChange={setViewMode}
            scanning={scanning}
            onScan={onScan}
            onAddDevice={() => document.getElementById("remote-address")?.focus()}
            onDirectConnectSubmit={onDirectConnect}
          />
          {scanError && (
            <p className="inline-error" role="alert">
              {scanError}
            </p>
          )}
          <div className="device-list" aria-busy={scanning}>
            {found.map((peer) =>
              viewMode === "list" ? (
                <DeviceTableRow
                  key={peer.id}
                  device={peer}
                  onConnect={handleConnect}
                  onRemove={onRemove}
                />
              ) : (
                <DeviceCard
                  key={peer.id}
                  device={peer}
                  onConnect={handleConnect}
                  onRemove={onRemove}
                />
              ),
            )}
            {found.length === 0 && (
              <div className="device-empty">
                <MonitorIcon size={38} />
                <h3>{filter || deviceFilter !== "all" ? c.noMatch : c.empty}</h3>
                <p>{filter || deviceFilter !== "all" ? c.filterHint : c.emptyHint}</p>
                {(filter || deviceFilter !== "all") && (
                  <button
                    className="quiet"
                    onClick={() => {
                      setFilter("");
                      setDeviceFilter("all");
                    }}
                  >
                    {c.clear}
                  </button>
                )}
              </div>
            )}
          </div>
        </section>
        <HostControlPanel />
      </div>
      <footer className="workspace-footer" aria-live="polite">
        <MonitorIcon size={19} />
        {count ? (
          <button className="quiet" onClick={onSessions}>
            {c.openSessions} · {count}
          </button>
        ) : (
          c.noSessions
        )}
      </footer>
    </div>
  );
}
