# OrchardPane

<!-- impeccable:product-schema 1 -->

## Platform

adaptive

## Users

People moving between their own computers and mobile devices, and people helping someone else remotely. Both use cases have equal priority.

## Product Purpose

Connect devices through video streaming and remote input. Make connecting, sharing, and ending access easy to understand and reach.

## Operating Context

Desktop and native mobile implementations are in scope. Devices may have a mouse and keyboard, only a touchscreen, or an external controller. Receiving and sharing are separate capabilities that must be explained for each platform.

## Capabilities and Constraints

The existing desktop application uses Rust, Tauri v2, React, and TypeScript. Android uses native Kotlin; Apple clients use Swift. Existing flows include nearby discovery, saved devices, direct addresses and invite links, pairing, hosting, and streaming controls. Capability presence in source does not prove successful operation on every platform.

Do not promise universal bidirectional control: platform permissions and implementation support must be verified. iOS hosting and input injection require particular scrutiny. Unimplemented options must never imply access protection or consent enforcement.

## Brand Commitments

Keep the OrchardPane name. Replace the current visual identity. The user requests a minimal interface, fewer steps, no duplicate actions, and platform appropriate components without losing a shared identity. RustDesk and Zoom are inspiration, not prescribed templates.

## Evidence on Hand

Three supplied desktop screenshots show Devices, Share Screen, and Settings. Source code provides the behavioral baseline. Marketing performance claims in README.md are not verified design evidence.

## Product Principles

- Present one clear action for each task.
- Make sharing, connection, and control state explicit.
- Show only supported, functional controls.
- Adapt input and navigation to the device and operating system.
- Keep session controls accessible without obscuring the stream.

## Open Decisions

The user selected Connection console and the original split composition, approved in .impeccable/mocks/console-original.png. DESIGN.md records the built identity. Desktop and Android captures provide visual evidence; Apple semantic styling and Dynamic Type remain source-only without Mac toolchain verification. Hero comparison passed at 83.41%; the responsive comparison remains OPEN at 75.7%, with manual confirmation that flagged regions are present. The final reviewer verdict resolves all four finish findings and grants SHIP for the reviewed visual scope only; it leaves the responsive gate OPEN and does not certify end-to-end behavior, active Android pairing protection, physical-tablet operation, or Apple runtime behavior.


