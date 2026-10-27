import { useEffect, useRef, type DependencyList } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen, type Event, type UnlistenFn } from "@tauri-apps/api/event";
import type { IpcCommands, IpcEvents } from "../types/ipc";

const lastLoggedAt = new Map<string, number>();
const LOG_INTERVAL_MS = 2_000;

/**
 * Rejection handler for fire-and-forget calls such as pointer events, key releases
 * and trace beacons. It records the failure instead of hiding it, at most once every
 * two seconds per call so a dropped connection cannot flood the console.
 */
export function warnOnReject(what: string): (error: unknown) => void {
  return (error: unknown) => {
    const now = Date.now();
    const last = lastLoggedAt.get(what);
    if (last !== undefined && now - last < LOG_INTERVAL_MS) {
      return;
    }
    lastLoggedAt.set(what, now);
    console.warn(`${what} failed`, error);
  };
}

type CommandArgs<K extends keyof IpcCommands> = IpcCommands[K]["args"];

/** The arguments are optional when every property of them is. */
type OptionalOrRequired<A> = object extends A ? [args?: A] : [args: A];

/**
 * Calls a Tauri command with checked arguments and result. The command table is
 * `IpcCommands` in types/ipc.ts; commands that take no arguments are called as
 * `ipc("name")`.
 */
export function ipc<K extends keyof IpcCommands>(
  command: K,
  ...args: CommandArgs<K> extends null ? [] : OptionalOrRequired<CommandArgs<K>>
): Promise<IpcCommands[K]["result"]> {
  return invoke<IpcCommands[K]["result"]>(command, args[0] ?? undefined);
}

/** Subscribes to a Rust-emitted event with a checked name and payload type. */
export function onIpcEvent<K extends keyof IpcEvents>(
  name: K,
  handler: (event: Event<IpcEvents[K]>) => void,
): Promise<UnlistenFn> {
  return listen<IpcEvents[K]>(name, handler);
}

/**
 * Hook to listen for Rust IPC events safely, eliminating unmount subscription races.
 * Disposes the subscription cleanly even if unmounted before the listen promise resolves.
 */
export function useIpcEvent<K extends keyof IpcEvents>(
  name: K,
  handler: (payload: IpcEvents[K]) => void,
  _deps?: DependencyList,
): void {
  const handlerRef = useRef(handler);
  useEffect(() => {
    handlerRef.current = handler;
  });

  useEffect(() => {
    let disposed = false;
    let unlisten: UnlistenFn | undefined;
    onIpcEvent(name, (event) => {
      if (!disposed) {
        handlerRef.current(event.payload);
      }
    })
      .then((fn) => {
        if (disposed) {
          fn();
        } else {
          unlisten = fn;
        }
      })
      .catch(warnOnReject(`listen:${name}`));
    return () => {
      disposed = true;
      unlisten?.();
    };
  }, [name]);
}

/**
 * Prepares file payload for transfer_file_to_peer.
 * Tauri JSON-serializes IPC arguments; a raw Uint8Array nested in an args object
 * serializes as {"0": 1, ...} rather than a JSON array sequence, breaking Serde
 * deserialization for Vec<u8>. We must convert to Array.from(bytes).
 * A binary streaming channel is WS-06's cross-workstream request.
 */
export function prepareFileTransferPayload(
  macId: string,
  fileName: string,
  bytes: Uint8Array,
): { macId: string; fileName: string; data: number[] } {
  return {
    macId,
    fileName,
    // WS-06 cross-workstream request: binary streaming channel for transfer_file_to_peer
    data: Array.from(bytes),
  };
}
