// Helpers for IPC calls whose result nobody waits for.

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
