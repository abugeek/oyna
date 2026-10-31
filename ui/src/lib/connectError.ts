export interface FriendlyConnectError {
  /** One plain sentence saying what went wrong. */
  title: string;
  /** What the person can do about it. */
  hint: string;
}

/**
 * Turns the raw error string from `connect_orchard_stream` into something a
 * first-time user can act on. Unknown errors keep their original text.
 */
export function explainConnectError(raw: string, host: string): FriendlyConnectError {
  const text = raw.toLowerCase();

  if (
    text.includes("pairing") &&
    (text.includes("tls") || text.includes("code") || text.includes("rejected"))
  ) {
    return {
      title: "The pairing code was not accepted.",
      hint: `Check the code shown on ${host} (Host tab) and try again. Codes change when the host restarts.`,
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
      hint: "Open OrchardPane on that computer and start hosting, then try again. The default port is 5901.",
    };
  }
  if (
    text.includes("timed out") ||
    text.includes("did not answer") ||
    text.includes("unreachable")
  ) {
    return {
      title: `${host} did not respond.`,
      hint: "Make sure both devices are on the same network, the host is awake, and your firewall allows OrchardPane.",
    };
  }
  return { title: raw || "Could not connect.", hint: "Check the address and try again." };
}
