# Oyna product and release contract — 2026-12-27

**Owner decision (10:26 Tashkent): defer native Mac Store edition.** The full native Mac app is the primary Mac product, distributed directly with Developer ID signing and notarization. The limited Store columns below describe an earlier proposal, not active implementation or release scope. Keep the iPhone/iPad TestFlight beta unchanged. Do not create a separate Mac Store target, strip features for the Store, or submit a placeholder. Retain the existing packaging checks for any later reconsideration. Public download publication and actual-device qualification remain separate.

Owner direction: keep one Oyna product and repository; when platform rules prevent a full-featured Store app, a genuinely useful limited edition may be distributed through the store and a full edition through an appropriate direct download. A presence-only placeholder is not a release candidate. Apple approval is not guaranteed.

## Platform and edition boundaries

| User job | Full native Mac (direct) | First proposed limited native Mac Store viewer | iPhone/iPad existing beta |
| --- | --- | --- | --- |
| Native device-selection UI | Keep | Reuse only what is needed for the limited job | Existing, unchanged |
| Open an explicitly authorized, user-consented remote display | Existing capability; exact packaged runtime still needs testing | Primary user job, view-only | Existing beta; exact device flow still needs testing |
| Mac receives remote input or shares itself as a host | Existing direct capability; preserve current consent and permission behavior | Not included in the first Store edition | Existing platform-specific capability boundaries unchanged |
| Advanced direct-only Mac features (including headless/pre-login, protected system operations, private virtual display) | Preserve existing source and release until a separate supported-feature decision | Not included; no host binaries, daemon, or access to direct host private data | Not added |
| Standalone CLI and developer fixtures | Retain existing development/test consumers | Not included in Store package | Existing tooling unchanged |
| Channel | Developer ID signed + Apple notarization | Existing Mac App Store platform record, automatic distribution signing, sandbox-local container | Existing internal TestFlight |

The proposed Store edition deliberately starts with **Mac-as-viewer, view-only** to make its utility and privilege boundary clear. It does not provide the full Mac-as-host flow, and it must not imply a disabled or incomplete feature is working. If another Store user job is chosen later, make it explicit and requalify it. Do not share private app containers or reuse the direct host's system grants as a shortcut. Preserve existing authorization and visible consent; nothing in this contract authorizes enabling remote access or connecting to someone else's device.

## Architecture boundaries

- Native UI stays native, portable audited core stays shared. No new universal UI framework, separate repository, protocol rewrite, or duplicated app architecture.
- Expose an independent app/build target only when it has real user functionality. The existing build-only probe is a test harness, never a release target.
- Select dependencies and resources by actual build membership; a runtime flag or hidden menu does not make host-only code appropriate for the Store binary. Keep host and developer tooling out of the Store product.
- Keep the direct app and its identity/credentials separate. Its signed package is already notarized, but that does not establish a successful real-device session or permission carryover. Verify exact signed artifacts before changing or retiring features.

## Completion gates

1. Reproducible native build on the stated supported OS floor; no unverified older OS support claim.
2. Existing direct and iPhone behavior preserved (normal explicit permission prompts and authorized device tests; no automatic approval).
3. Genuinely useful limited viewer flow demonstrated on explicitly authorized test devices and data, including refusing/ending a session; no real personal desktop used as a review environment.
4. Store archive structurally excludes privileged/host-only components; sandbox, team, bundle ID, profile, and signing validation pass. Existing `scripts/check-macos-store-bundle.py` is a packaging preflight, not functional certification.
5. Upload only the validated real app to internal TestFlight first. Export compliance accurately scoped to that build; user elected deferral of France. Public review/marketplace availability is separate and requires the complete app-specific privacy, metadata, compliance, and reviewer setup. No hidden features or placeholders; comply with [Apple App Review Guidelines](https://developer.apple.com/app-store/review/guidelines/), including minimum functionality and Mac Store restrictions.

The current recorded state is: iPhone/iPad beta accepted; direct Mac artifact notarized; native sandbox probe and core-renderer components verified; independent functional Mac Store viewer **not yet built or uploaded**.

### Parallel feasibility review

Existing code has a mixed-purpose Mac client session bridge. The present one-off consent flow is not proof of permanent view-only authorization; hiding input controls or merely removing host binaries is insufficient to meet the narrower view-only contract. Existing host-side view-only restrictions have tests, but no complete independently qualified permanent view-only client entry point was found. A potential alternative is a **client-only** native Store edition that cannot host the Mac but retains the existing explicitly authorized client experience. That is a product scope decision, not a claim that a Store build already exists. It still requires real source/build separation, platform compliance and consent tests. Do not silently substitute it for the stricter proposed view-only edition or invent a new authorization mode as a packaging shortcut.
