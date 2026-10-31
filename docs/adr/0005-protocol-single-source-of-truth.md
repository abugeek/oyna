# ADR 0005: `OPV1` Protocol Single Source of Truth and Conformance Vectors

## Status

Accepted. WS-12a (Rust: specification, conformance vectors, shared `opv1` module, adapter migration) is implemented. The Swift and Kotlin single-source moves are WS-12 steps 4 and 5.

## Context

OrchardPane's TCP stream framing protocol (`OPV1` 16-byte header: 4-byte `"OPV1"` magic, `u8` packet type, `u8` flags, `u16` reserved, `u32` sequence, `u32` payload length, followed by type-specific payloads and Annex-B/AV1 NAL helpers) was hand-written in six separate locations across three languages with no shared test suite (`docs/tasks/26-quality-overhaul/FINDINGS.md` Cross-Language Duplication; `ws12-protocol-single-source-and-conformance.md`):
- **Rust (2 copies):** `crates/windows-host/src/protocol.rs` (host writer/reader) and `src-tauri/src/stream_client.rs` (viewer reader/writer).
- **Swift (3 copies):** `apple-client-core/Sources/OrchardStreamCore/{OPV1Framer,OPV1Packet}.swift`, `macos-host/Sources/OrchardPaneHost/Protocol.swift`, and `macos-client/Sources/OrchardNativeClient/main.swift`.
- **Kotlin (2 copies):** `android-client/app/src/main/java/dev/orchardpane/mobile/StreamClient.kt` and `ScreenHostService.kt`.

Any bug fix or wire-limit adjustment (such as the 16 MiB `MAX_OPV1_PAYLOAD` check or `KeyEvent` / `PointerEvent` layout) must be manually synchronized across all six implementations, creating high risk of silent cross-platform wire drift.

## Decision

In `WS-12`, we will eliminate intra-language duplication and enforce cross-language wire compatibility using a canonical specification and shared golden test vectors:

1. **Canonical Wire Specification (`docs/design/opv1-wire.md`):** Consolidate `macos-host/PROTOCOL.md` and the six implementations into a single byte-exact specification defining the 16-byte `OPV1` header (magic, type, flags, reserved `u16`, sequence `u32`, payload length `u32`), endianness, maximum payload size (`MAX_OPV1_PAYLOAD = 16 MiB`), reserved-byte and unknown-type semantics, trailing-byte rules, and every actual packet type: `hello`, `helloAck`, `video`, `mouse`, `key`, `control`, `ping`, `pong`, `nack`, `feedback`, `timing`, `capabilities`, `audio`, `clipboard`, `notice`, `gamepad`.
2. **One Implementation Per Language:**
   - **Rust:** Extract a pure, I/O-free `crates/orchard-transport/src/opv1.rs` module (`PacketHeader`, `PacketType`, `Packet`, `encode_packet`, `decode_header`, `decode_packet`, `MAX_OPV1_PAYLOAD`) plus a `cargo-fuzz` target (`fuzz/fuzz_targets/opv1_parse.rs`, registered in the existing `fuzz/` workspace). Replace the duplicate definitions in `crates/windows-host/src/protocol.rs` and `src-tauri/src/stream_client.rs` with thin async socket adapters over `orchard_transport::opv1`.
   - **Swift:** Use `apple-client-core` (`OrchardStreamCore`) as the single Swift implementation and delete the duplicate `OPV1` framing code in `macos-host/Sources/OrchardPaneHost/Protocol.swift` and `macos-client/Sources/OrchardNativeClient/main.swift`.
   - **Kotlin:** Extract `android-client/app/src/main/java/dev/orchardpane/mobile/Opv1Protocol.kt` and delete the duplicated framing code in `StreamClient.kt` and `ScreenHostService.kt`.
3. **Shared Golden Conformance Vectors (`tests/conformance/opv1-vectors.json`):** Generate a checked-in JSON corpus from a Rust generator (`crates/orchard-transport/examples/gen_opv1_vectors.rs`) containing both valid packets (every `PacketType` and boundary values like `0`, `u16::MAX`, `u32::MAX`, `u64::MAX`, empty payloads, oversized notices) and invalid inputs (`bad_magic`, `truncated_header`, `truncated_payload`, `length_exceeds_max`). Unknown packet types are **valid** at the framing layer and are forwarded as `PacketType::Unknown`; only a strict type parser returns `unknown_packet_type`. Run this exact JSON corpus in `cargo test`, `swift test`, and `./gradlew test` in CI.

### Open Items (Resolved During `WS-12a`)

- The existing wire discrepancies are catalogued and resolved in `docs/design/opv1-wire.md` section 7.
- `crates/orchard-transport/src/opv1.rs` uses pure borrowed slices and `alloc` (`Vec`) for the convenience encoder; it does not require I/O or `unsafe`.
- Schema-driven codegen remains deferred until the golden-vector harness has caught up across languages.

## Consequences

- **Positive:** Cuts `OPV1` implementations from 6+ down to 3 (one per language) and guarantees in CI that Rust, Swift, and Kotlin agree byte-for-byte on both valid frames and malformed-input rejection.
- **Negative:** Requires keeping `tests/conformance/opv1-vectors.json` regenerated whenever a packet type is added.

## Alternatives

- **Status quo (6+ independent implementations):** Rejected; already caused inconsistent bounds checking and duplicated parser maintenance across platforms.
- **Schema-driven code generation (Kaitai Struct / Protobuf / custom codegen):** Deferred (`TIPS.md` §1); for a 16-byte fixed header and ~15 small control packets, introducing a multi-language codegen build dependency adds more build complexity than one module per language verified against shared golden JSON vectors.
- **Route all `OPV1` parsing through Rust C FFI:** Used for stateful crypto/PAKE (`OPA2` in ADR 0001) and UDP FEC (`OPV2`), but adds unnecessary FFI buffer-marshalling boilerplate for simple 16-byte TCP framing headers in Swift and Kotlin.
