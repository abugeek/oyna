# Oyna Apple signing: one team, distinct distribution types

The intended Apple Developer team is `JVSN9NMGVQ`. Keep the existing product identities stable:

| Build | Bundle identifier | Signing route |
| --- | --- | --- |
| iPhone and iPad, including widget | `oyna.abugeek.ios`, `oyna.abugeek.ios.widgets` | Xcode automatic signing for team JVSN9NMGVQ; Apple Development for device/archive, Apple Distribution via Xcode for TestFlight export |
| Native Mac development host | `oyna.abugeek.macos` | Apple Development belonging to the same team, selected by actual certificate team |
| Native Mac direct-download host | `oyna.abugeek.macos` | Developer ID Application belonging to the same team; hardened runtime, Apple timestamp, notarization and stapling |
| Future native Mac App Store viewer | `oyna.abugeek.ios` on the existing Mac platform record | Xcode automatic App Store distribution, independent sandboxed target and profile; never the direct host bundle |

Do not use the first certificate that Keychain happens to list. The resolver validates available code-signing identities against the public certificate's organizational unit (team), not the name or list order. Extra certificates from other teams are deliberately ignored. Missing or ambiguous identities fail before any build. An explicitly empty `OYNA_CODESIGN_IDENTITY` continues to mean an unsigned CI/local snapshot build; contributors with their own developer account may explicitly supply their own team for local development, not for the published Oyna release.

## Local preflight (no signing, uploads or private-key exports)

```bash
python3 scripts/resolve-apple-signing.py --kind development
python3 scripts/resolve-apple-signing.py --kind developer-id
python3 scripts/check-ios-testflight-archive.py /path/to/Oyna.xcarchive
bash scripts/make-macos-installer.sh --check-signing --notary-profile oyna-notary /path/to/Oyna.app
```

The first two commands return only the signing certificate fingerprint used by `codesign`; the certificate's private key stays in Keychain. Do not paste Keychain exports, passwords, API keys, provisioning-profile contents, or app-specific passwords into Git or chat. Apple Distribution may be cloud-managed by Xcode and absent from the local Keychain; that is not evidence a new certificate is required. The earlier iOS export succeeded using automatic distribution signing for this team.

## Repeatable release workflow

- iOS/iPadOS: use Xcode's automatic signing and the app/widget identity already configured in `ios-client/project.yml`. Increment the build number for each actual new submission. Archive, run the read-only archive check, and use Xcode's Organizer or the saved `scripts/oyna-testflight-export-options.plist` only for an intentionally approved TestFlight upload. Its destination is upload, so do not use it for ordinary local builds. No distribution signing identity or password is embedded in the template. Verify App Store Connect processing and export compliance separately.
- Direct Mac release: build the exact intended source first. The installer script's `--notary-profile oyna-notary` selects the local valid Developer ID certificate from the intended team if no explicit identity was given. The release signature is applied inside-out to the known bundled components, with their existing distinct identifiers, and the outer app is validated afterward. Notarization and Gatekeeper checks are separate from functional runtime verification. Do not replace an existing user's installation merely to check signing. The earlier package is already notarized; do not re-submit it.
- Mac App Store viewer: do not upload an unsigned, combined or privileged-host build. Wait for an independent native viewer-only application and check `docs/macos-testflight-readiness.md` before using Apple automatic export.

## Expiry and recovery

At the Dec 27, 2026 check, the intended team had one valid local Apple Development identity (expires March 1, 2027 UTC) and one valid local Developer ID Application identity (expires January 26, 2028 UTC). No local Apple Distribution identity was visible, but automatic Xcode export was verified previously. Other-team development certificates remain untouched. Monitor the exact intended-team certificates ahead of expiry and renew through the owner's developer account before they expire. Do not revoke a functioning certificate or replace a private key because a separate build is misconfigured. Keep the Mac's existing Keychain and notarytool profile protected; if another machine needs signing, set it up through Apple's supported Xcode/Keychain workflow rather than copying private keys into source control.

References: [Apple certificate types](https://developer.apple.com/help/account/certificates/certificates-overview/), [Mac code signing](https://developer.apple.com/documentation/xcode/creating-distribution-signed-code-for-the-mac/), [notarization](https://developer.apple.com/documentation/security/notarizing-macos-software-before-distribution).

### Verification of this signing change

Eight synthetic identity-selection tests and all twelve Mac Store packaging-check tests passed. Both Mac development entry points rejected an invalid explicit identity before compilation. The direct Mac release preflight selected the existing intended-team Developer ID certificate and rejected an incorrect certificate without packaging or notarizing. An inert synthetic ad-hoc app with matching bundle structure completed the full local DMG packaging path, including strict recursive signature verification, all distinct component identifiers, and the disk-image hash check. The prior accepted iOS archive passed the app/widget identity and version checks; the saved non-secret export options match those used in the successful upload. The real notarized ZIP was not regenerated or modified. No new key or certificate was created, exported, or revoked.
The unsigned Apple CI workflow additionally includes the credential-free signing and Store-check regression suites, validates each changed shell script, and lints the non-secret export plist. The equivalent local checks passed, and the workflow YAML parsed. Remote CI has not been run because these changes are local only.
The archived iOS app/widget profiles also passed team, application ID and expiry validation. The Mac Store packaging gate now checks profile team, application ID, expiration and development flags; all 16 synthetic gate tests passed (24 signing/packaging tests total). The native build probe is not a distribution candidate. Other known personal Apple app configurations were checked read-only: Octana's iOS/macOS app targets and Cubiq's app/widget targets already use the same intended paid team. This is a project-settings check, not a new release qualification for those apps; no other repository was changed.
