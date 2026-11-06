export interface FriendlyConnectError {
  /** One plain sentence saying what went wrong. */
  title: string;
  /** What the person can do about it. */
  hint: string;
  /** If the host is currently in use by another device, the holder device's name (Phase 2 D9 / SC3). */
  inUseHolder?: string;
}

/** Must match `HOST_TOO_OLD_MESSAGE` in `src-tauri/src/stream_client.rs`. */
export const HOST_TOO_OLD_MESSAGE =
  "This host is running an old, insecure version. Update it.";

/**
 * Turns the raw error string from `connect_oyna_stream` into something a
 * first-time user can act on. Unknown errors keep their original text.
 */
export function explainConnectError(raw: string, host: string): FriendlyConnectError {
  const text = raw.toLowerCase();

  // A policy refusal, not a transient error: say exactly what is wrong and
  // never suggest retrying a plaintext host (plan 13 SEC1).
  if (raw === HOST_TOO_OLD_MESSAGE || text.includes("old, insecure version")) {
    return {
      title: HOST_TOO_OLD_MESSAGE,
      hint: "Install the latest Oyna on that computer, then start hosting again.",
    };
  }
  if (
    text.includes("pairing") &&
    (text.includes("tls") || text.includes("code") || text.includes("rejected"))
  ) {
    return {
      title: "The pairing code was not accepted.",
      hint: `Check the code shown on ${host} (Host tab) and try again. Codes change when the host restarts.`,
    };
  }
  if (text.includes("in use by")) {
    const idx = text.indexOf("in use by");
    const rawHolder = raw.slice(idx + 9).trim().replace(/\.$/, "");
    const holder = rawHolder || "another device";
    return {
      title: `${host} is in use by ${holder}.`,
      hint: `Move the session here to disconnect ${holder} and stream to this screen.`,
      inUseHolder: holder,
    };
  }
  if (text.includes("rejected")) {
    return {
      title: "The host refused the connection.",
      hint: "Another viewer may already be using it, or the host asked for approval. Check the host screen.",
    };
  }
  if (text.includes("refused") || text.includes("10061")) {
    return {
      title: `Nothing is listening on ${host}.`,
      hint: "Open Oyna on that computer and start hosting, then try again. The default port is 5901.",
    };
  }
  if (
    text.includes("timed out") ||
    text.includes("did not answer") ||
    text.includes("unreachable")
  ) {
    return {
      title: `${host} did not respond.`,
      hint: "Make sure both devices are on the same network, the host is awake, and your firewall allows Oyna.",
    };
  }
  return { title: raw || "Could not connect.", hint: "Check the address and try again." };
}
