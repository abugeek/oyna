# Watch in a browser • G-S9 review

**Decision.** Reject plain HTTP on the LAN for both viewing and controller pairing. Permit a controlled-LAN, one-viewer prototype using a mobile or desktop browser and an explicitly operated desktop helper. Keep production distribution, native mobile capture and browser input gated.

The [guest controller proposal](phase-3/14-beyond-the-competition.md) assumes the QR fingerprint can protect JavaScript loaded over HTTP. A network attacker can replace the code doing the checking. The replacement can read the fragment and display a plausible page while forwarding video. The [WebRTC security architecture](https://www.rfc-editor.org/rfc/rfc8827.html) makes code delivery and authenticated signaling part of the trust boundary.

## Trust and exposure

The host OS, browser, helper, trusted certificate authority and local DNS configuration are trusted. The network and guest are untrusted. A guest can record, photograph or forward a screen once approved. The host should select a single application window and keep invitations, notifications and other secrets outside that surface. Check the guest code in person or over a separate trusted channel. A relayed code cannot prove physical proximity.

| Boundary | Required behavior |
| --- | --- |
| Page delivery | Serve guest code and signaling on the same HTTPS origin with a certificate already trusted by guests. No third-party scripts, framing, remote fonts, redirects, service workers, caches, analytics or certificate exceptions. Plain HTTP is confined to IPv4 loopback. |
| Operator | Separate loopback listener. Exact Host and POST Origin checks, JSON only, no CORS, no remote host routes. Local processes and browser extensions are trusted. Only one session per process. |
| Invitation | 256 random bits in the URL fragment, immediately removed from history. No token in path, query, logs, persistent storage or referrer. One claim within 90 seconds. An intercepted link can deny service. It cannot approve viewing. |
| Approval | Lock the first receive-only offer, including its DTLS fingerprint. Show a random six-digit code only on the claiming browser. The host enters that code once. A wrong answer cancels the invitation. Only then may the host pick a capture surface and issue a single send-only answer. A new viewer needs a new invite and fresh approval. |
| Capabilities | One video transceiver. No audio, data channels, renegotiation, pairing keys, input, files, clipboard, trust store, notifications or upgrades. Never share a controller invitation with this service. |
| Connectivity | No configured STUN, TURN, relay or public signaling endpoint. Limit offered candidates to local UDP host addresses or browser mDNS names. Reject extra media and unsupported candidates. [ICE address privacy](https://www.rfc-editor.org/rfc/rfc8828.html) varies by browser. Signaling reveals network metadata to the helper and peer. A private address or mDNS name cannot guarantee a physical LAN. Isolate the test network and disallow external routes. |
| Termination | Host stops tracks and closes the peer locally before notifying the server. End on system stop, page exit, failed connection, lost signaling lease or session deadline. No automatic reconnect. Clearing signaling alone cannot recall previously delivered pixels. |
| Abuse | Cap request bytes, SDP size, candidate count, active sessions, connection time and request rate. No file uploads or proxying. Denial of service and compromised endpoints remain possible. |

## Release gates

Use a real trusted HTTPS origin and test with separate physical devices. Include Safari on iPhone, iPad and Mac, Chrome on Android and Windows, Edge, Firefox and any target TV. Check QR handling, autoplay, rotation, visibility of the host indicator and Stop, screen lock, network loss, ICE address exposure, replay and stale-tab cleanup. Inspect actual candidate pairs and negotiate media per browser. Measure encode cost and power against native mirroring. Verify certificate provisioning and renewal before packaging. The helper never requests a certificate or changes trust settings.

Mobile users can view via the guest page. A phone or tablet screen can be mirrored into an existing Oyna desktop window that the desktop operator selects. Direct mobile publishing requires separate capture-lifecycle, network and battery testing. The [screen capture specification](https://www.w3.org/TR/mediacapture-screen-share/) requires explicit capture selection. Browser gamepads, unattended hosting, public relays and native capture hooks remain outside this approval.
