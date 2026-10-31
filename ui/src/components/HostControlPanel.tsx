import { useState, useEffect, useCallback } from 'react';
import type { DisplayInfo, HostAddressInfo, HostStatus } from '../types/ipc';
import { ipc, onIpcEvent, warnOnReject } from '../lib/ipc';
import { useConsoleCopy } from '../design/consoleCopy';
import { MonitorIcon } from '../design/icons';
import { currentPlatform } from '../design/platform';

const newPin = () => String(100000 + crypto.getRandomValues(new Uint32Array(1))[0]! % 900000);
export function HostControlPanel() {
 const c = useConsoleCopy();
 const [status, setStatus] = useState<HostStatus | null>(null);
 const [displays, setDisplays] = useState<DisplayInfo[]>([]);
 const [addresses, setAddresses] = useState<HostAddressInfo[]>([]);
 const [displayId, setDisplayId] = useState(0);
 const [pin, setPin] = useState(newPin);
 const [viewOnly, setViewOnly] = useState(true);
 const [preset, setPreset] = useState<'desk' | 'game'>('desk');
 const [busy, setBusy] = useState(false);
 const [loaded, setLoaded] = useState(false);
 const [error, setError] = useState<string | null>(null);
 const [copied, setCopied] = useState<'pin' | 'link' | null>(null);
 const running = status?.is_hosting ?? false;
 const supported = currentPlatform === 'windows';
 const refresh = useCallback(async () => {
   const result = await ipc('get_host_status'); setStatus(result);
   if (result.is_hosting && typeof result.auth_mode === 'object' && 'Pin' in result.auth_mode) setPin(result.auth_mode.Pin);
 }, []);
 useEffect(() => {
   if (!supported) return;
   let cancelled = false;
   Promise.all([ipc('get_host_status'), ipc('list_local_displays'), ipc('get_host_addresses')]).then(([state, screens, addrs]) => {
     if (cancelled) return; setStatus(state); setDisplays(screens); setAddresses(addrs);
     setDisplayId(screens.find(d => d.is_primary)?.id ?? screens[0]?.id ?? 0);
     if (state.is_hosting && typeof state.auth_mode === 'object' && 'Pin' in state.auth_mode) setPin(state.auth_mode.Pin);
   }).catch((err: unknown) => { if (!cancelled) setError(String(err)); }).finally(() => { if (!cancelled) setLoaded(true); });
   const listeners = ['host-started', 'host-stopped'] as const;
   const subscriptions = listeners.map(name => onIpcEvent(name, () => { void refresh().catch(warnOnReject('refresh host status')); }));
   return () => { cancelled = true; subscriptions.forEach(subscription => { void subscription.then(fn => fn()).catch(warnOnReject('unlisten host status')); }); };
 }, [refresh, supported]);
 async function toggle() {
   if (busy) return; setBusy(true); setError(null);
   try {
     if (running) { await ipc('stop_hosting'); setStatus(null); setPin(newPin()); }
     else setStatus(await ipc('start_hosting', {req:{display_id:displayId,auth_mode:{Pin:pin},port:5901,default_view_only:viewOnly,mode:preset,fps:preset === 'game' ? 120 : 60,bitrate_kbps:preset === 'game' ? 80000 : 50000}}));
   } catch (err: unknown) { setError(String(err)); } finally { setBusy(false); }
 }
 async function copy(kind: 'pin' | 'link') {
   const address = addresses.find(a => !a.is_vpn_or_tailscale && !a.ip.startsWith('127.'))?.ip ?? addresses.find(a => !a.ip.startsWith('127.'))?.ip;
   if (kind === 'link' && !address) { setError(c.noAddress); return; }
   try { await navigator.clipboard.writeText(kind === 'pin' ? pin : 'orchardpane://' + address + ':' + (status?.bound_port || 5901) + '?pin=' + pin); setCopied(kind); }
   catch (err: unknown) { console.warn('Copy failed', err); setError(c.copiedError); }
 }
 return <aside className="local-workspace" aria-labelledby="local-heading">
   <h2 id="local-heading">{c.local}</h2><div className="local-identity"><MonitorIcon size={46} /><div><h3>{currentPlatform === 'windows' ? 'Windows PC' : currentPlatform === 'macos' ? 'Mac' : 'OrchardPane'}</h3><p>{currentPlatform === 'web' ? c.unavailable : currentPlatform}</p></div></div>
   <section className="sharing-section"><h3>{c.sharing}</h3><p className="sharing-state" role="status"><i className={running ? 'live-dot' : ''} />{running ? c.sharingOn : c.sharingOff}</p></section>
   {error && <div className="inline-error" role="alert"><p>{error}</p>{!running && <button onClick={() => {
       setError(null);
       void Promise.all([refresh(), ipc('list_local_displays'), ipc('get_host_addresses')]).then(([, screens, addrs]) => {
         setDisplays(screens); setAddresses(addrs); setDisplayId(screens.find(d => d.is_primary)?.id ?? screens[0]?.id ?? 0);
       }).catch((err: unknown) => setError(String(err)));
     }}>{c.retry}</button>}</div>}
   {!loaded && supported && <p role="status">{c.loading}</p>}
   <fieldset disabled={running || busy || !supported} className="sharing-fields">
     <label htmlFor="share-display">{c.display}</label><select id="share-display" value={displayId} onChange={e => setDisplayId(Number(e.target.value))}>{displays.length === 0 && <option value={displayId}>{c.noDisplay}</option>}{displays.map(d => <option key={d.id} value={d.id}>{d.name} · {d.width} × {d.height}</option>)}</select>
     <div className="access-group"><span id="access-label">{c.access}</span><div className="segmented" role="group" aria-labelledby="access-label"><button type="button" aria-pressed={viewOnly} onClick={() => setViewOnly(true)}>{c.viewOnly}</button><button type="button" aria-pressed={!viewOnly} onClick={() => setViewOnly(false)}>{c.control}</button></div><p>{viewOnly ? c.viewHint : c.controlHint}</p></div>
     <details className="stream-options"><summary>{c.advanced}</summary><label htmlFor="stream-preset">{c.advanced}</label><select id="stream-preset" value={preset} onChange={e => setPreset(e.target.value === 'game' ? 'game' : 'desk')}><option value="desk">{c.desk}</option><option value="game">{c.game}</option></select></details>
   </fieldset>
   {running && <section className="pairing-section"><h3>{c.code}</h3><output className="pairing-code">{pin.slice(0,3)} {pin.slice(3)}</output><div className="pairing-actions"><button onClick={() => void copy('pin')}>{copied === 'pin' ? c.copied : c.copyCode}</button><button disabled={addresses.length === 0} onClick={() => void copy('link')}>{copied === 'link' ? c.copied : c.copyLink}</button></div></section>}
   <button className={running ? 'danger sharing-action' : 'primary sharing-action'} disabled={busy || (!running && (!supported || !loaded || displays.length === 0))} onClick={() => void toggle()}>{busy ? c.working : running ? c.stop : c.start}</button>
   {!supported && <p className="support-note">{c.unavailable}</p>}
 </aside>;
}
