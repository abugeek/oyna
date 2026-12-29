# Watch in a browser

Controlled-LAN prototype for a single, approved guest. Read the [security review](../../docs/plans/browser-watch-security.md) before enabling network access. This optional desktop helper uses a browser's capture picker and WebRTC encoder. It has no access to Oyna's pairing database, native controls or Drop.

## Try it on one computer

From the repository root, use Node.js 22 or newer.

```sh
cd tools/browser-watch
npm ci --ignore-scripts
npm start
```

Open the printed **host** address on this computer in a desktop browser. Select **Create invitation** and copy the link to a separate browser window on the same computer. Both listeners use loopback by default. A phone cannot use the loopback link.

1. The guest chooses **Request to watch**. The one-use link expires in 90 seconds. Use the private link directly, including its fragment.
2. Ask the guest for the six digits displayed on their screen. Enter them in the host page within 60 seconds. An incorrect code ends the session. Stop if the request is unexpected.
3. Select **Choose what to share** within 60 seconds. Prefer one window. Avoid showing the invitation, code or other sensitive information. A guest can record anything they can see.
4. Use **Stop sharing** or the browser's capture indicator to end the stream. Closing the host page also stops capture. The session lasts at most 30 minutes. Keep the controls page running. A suspended browser or network outage can expire its lease. Exit the helper with Ctrl+C after stopping the share.

## Use a second device

The operator must already have a DNS name pointing to this desktop's private address and a matching certificate trusted by the guest browser. An explicitly trusted IP certificate is also supported. Configure these environment variables for the helper. Keep keys outside the repository and readable only by the operator.

| Variable | Example |
| --- | --- |
| OYNA_WATCH_BIND | 192.168.1.20 |
| OYNA_WATCH_ORIGIN | https://watch.example.org:8443 |
| OYNA_WATCH_CERT | /secure/path/fullchain.pem |
| OYNA_WATCH_KEY | /secure/path/private-key.pem |
| OYNA_WATCH_HOST_PORT | 49190 (optional fixed loopback port for native shortcuts) |

Use the exact origin without a trailing slash. Use a private network under your control. No port forwarding, public reverse proxy or TLS warning bypass. The helper checks the certificate's dates and hostname. Client trust and DNS must be provisioned separately. Only the guest listener is bound to the configured private address. No media goes through the helper. Browser ICE needs local UDP connectivity and can require multicast DNS.

Start the helper first. To enable the optional **Watch in a browser** shortcut, launch the macOS or Windows app with the same OYNA_WATCH_HOST_PORT value (1024–65535) in its environment. **This Mac** or Windows settings opens the loopback controls. Keep that port reserved for this helper. The shortcut is hidden by default. You can always use the printed host address directly.

- **Mac or Windows source** — Choose the desired window or display in the desktop browser.
- **Android, iPhone or iPad source** — First mirror to a trusted desktop using native Oyna. Select only that viewer window in the desktop browser. The desktop re-encodes the picture. Direct phone publishing is outside this prototype.
- **Guests on any platform** — Scan the HTTPS QR with the system camera or open the guest link in a browser. There is no Oyna install or pairing step. If video cannot connect, stop the session and use native Oyna or a tested browser. Do not relax security settings.

## Verification

```sh
npm test
npx playwright install chromium firefox webkit
npm run test:browser
npm run test:browser -- chromium
```

The protocol tests use OpenSSL to create a temporary loopback test certificate. They never modify the machine's trust settings. The browser test uses a synthetic 320 × 180 canvas and actual WebRTC connections. It checks that capture waits for approval, only video arrives and Stop ends the source and guest tracks. The engine matrix reports unsupported or failed runs as failures. A headless run does not validate a physical device or its screen picker.
