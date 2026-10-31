import { useState } from "react";
import { HostControlPanel } from "./HostControlPanel";
import { MonitorIcon, ScanIcon } from "../design/icons";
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
  const found = peers.filter((p) =>
    (p.name + " " + p.host).toLocaleLowerCase().includes(filter.trim().toLocaleLowerCase()),
  );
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
            <button className="quiet" disabled={scanning} onClick={onScan}>
              <ScanIcon size={20} className={scanning ? "is-scanning" : ""} />
              {scanning ? c.refreshing : c.refresh}
            </button>
          </div>
          {(peers.length > 4 || filter) && (
            <input
              className="device-filter"
              aria-label={c.filter}
              placeholder={c.filterHint}
              value={filter}
              onChange={(e) => setFilter(e.target.value)}
            />
          )}
          {scanError && (
            <p className="inline-error" role="alert">
              {scanError}
            </p>
          )}
          <div className="device-list" aria-busy={scanning}>
            {found.map((peer) => (
              <article className="device-row" key={peer.id}>
                <MonitorIcon size={38} aria-hidden="true" />
                <div className="device-identity">
                  <h3>{peer.name}</h3>
                  <p>
                    {peer.osKind && peer.osKind !== "unknown"
                      ? (peer.osKind === "macos"
                          ? "macOS"
                          : peer.osKind === "windows"
                            ? "Windows"
                            : "Linux") + " · "
                      : ""}
                    {peer.host}:{peer.port}
                  </p>
                </div>
                <span
                  className={
                    "device-status " + (peer.connected || peer.discovered ? "available" : "")
                  }
                >
                  <i />
                  {peer.connected ? c.connected : peer.discovered ? c.nearby : c.remembered}
                </span>
                <button
                  className="quiet device-connect"
                  onClick={() => (peer.connected ? onSessions() : onConnect(peer))}
                >
                  {peer.connected ? c.openSessions : c.connect}
                </button>
                {peer.saved && (
                  <details className="device-menu">
                    <summary aria-label={c.settings + ": " + peer.name}>···</summary>
                    <button
                      onClick={() => {
                        if (window.confirm(c.removeConfirm)) onRemove(peer.id);
                      }}
                    >
                      {c.forget}
                    </button>
                  </details>
                )}
              </article>
            ))}
            {found.length === 0 && (
              <div className="device-empty">
                <MonitorIcon size={38} />
                <h3>{filter ? c.noMatch : c.empty}</h3>
                <p>{filter ? c.filterHint : c.emptyHint}</p>
                {filter && (
                  <button className="quiet" onClick={() => setFilter("")}>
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
