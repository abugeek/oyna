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
 * Uploads a file through the raw IPC body instead of a JSON `number[]`.
 *
 * Tauri serializes command arguments as JSON, but takes a top-level Uint8Array
 * or ArrayBuffer as a raw request body. Peer metadata travels in percent-encoded
 * headers `x-orchard-mac-id` and `x-orchard-file-name`.
 */
export function uploadFileToPeer(
  macId: string,
  fileName: string,
  bytes: Uint8Array | ArrayBuffer,
): Promise<string> {
  return invoke<string>("transfer_file_to_peer_bytes", bytes, {
    headers: {
      "x-orchard-mac-id": encodeURIComponent(macId),
      "x-orchard-file-name": encodeURIComponent(fileName),
    },
  });
}

/**
 * Exact prefix returned by connect_orchard_stream when a host requires legacy
 * OPA1 pairing rather than OPA2.
 */
export const LEGACY_PAIRING_REQUIRED_PREFIX = "legacy_pairing_required:";

/**
 * Temporary fallback phrase emitted by stream_client.rs prior to WS-03c merging.
 * TODO: Remove this fallback after WS-03c merges and the backend strictly uses
 * LEGACY_PAIRING_REQUIRED_PREFIX.
 */
export const TEMPORARY_LEGACY_PAIRING_FALLBACK_PHRASE = "may only support legacy pairing";

/**
 * Returns true if an error from connect_orchard_stream indicates that the host
 * requires legacy (OPA1) pairing rather than the secure OPA2 protocol.
 */
export function isLegacyPairingRequired(error: unknown): boolean {
  let message = "";
  if (typeof error === "string") {
    message = error;
  } else if (error instanceof Error) {
    message = error.message;
  } else if (typeof error === "object" && error !== null && "message" in error) {
    const candidate = (error as Record<string, unknown>).message;
    if (typeof candidate === "string") {
      message = candidate;
    }
  }

  if (!message) {
    return false;
  }

  return (
    message.startsWith(LEGACY_PAIRING_REQUIRED_PREFIX) ||
    // Temporary fallback phrase from src-tauri/src/stream_client.rs prior to WS-03c merge.
    // TODO: remove after WS-03c merges.
    message.includes(TEMPORARY_LEGACY_PAIRING_FALLBACK_PHRASE)
  );
}
