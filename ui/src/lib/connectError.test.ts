import { describe, expect, it } from "vitest";

import { HOST_TOO_OLD_MESSAGE, explainConnectError } from "./connectError";

describe("explainConnectError", () => {
  it("shows the exact refusal for a host that only speaks plaintext", () => {
    const shown = explainConnectError(HOST_TOO_OLD_MESSAGE, "192.168.1.10");
    expect(shown.title).toBe(
      "This host is running an old, insecure version. Update it.",
    );
    expect(shown.hint).not.toMatch(/try again/i);
  });

  it("does not turn the refusal into a retry hint", () => {
    const shown = explainConnectError(
      `device session with 192.168.1.10:5901: this host is running an old, insecure version. update it.`,
      "192.168.1.10",
    );
    expect(shown.title).toBe(HOST_TOO_OLD_MESSAGE);
  });

  it("keeps the existing pairing message", () => {
    const shown = explainConnectError(
      "TLS pairing with 192.168.1.10:5901: pairing rejected",
      "192.168.1.10",
    );
    expect(shown.title).toBe("The pairing code was not accepted.");
  });
});
