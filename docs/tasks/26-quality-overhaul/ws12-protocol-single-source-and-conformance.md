# WS-12 — One Source of Truth for Wire Protocols & Cross-Language Conformance

**Branch:** `quality/ws12-protocol-ssot` · **Wave:** 2 · **Needs merged:** WS-04, 05, 06, 09, 10

## Goal

OPV1 framing (and the OPV2 and Annex-B/AV1 helpers) is written separately in Rust
(`windows-host/src/protocol.rs`, `src-tauri/src/stream_client.rs`), Swift
(`apple-client-core`, `macos-host/Protocol.swift`, `macos-client/main.swift`) and Kotlin
(`StreamClient.kt`, `ScreenHostService.kt`). Nothing checks that these copies agree.
After this workstream there is **one implementation per language**, and all of them
pass the **same golden test vectors**.

## Owns

`tests/conformance/**` (new), `crates/orchard-transport/src/opv1.rs` (new) and the
protocol modules in each language. This is a cross-cutting workstream, so announce it
and keep other branches out of these files while it runs.

## Steps

### 1. Write the spec down
`docs/design/opv1-wire.md`: every packet type (Hello, HelloAck, Mouse, Key, Gamepad,
Nack, Feedback, Timing, Audio, …), with byte layout, endianness, field ranges, and how
receivers treat unknown types or extra trailing bytes. Read all the implementations,
and note **every disagreement**. Those notes become the first conformance vectors.
`macos-host/PROTOCOL.md` may already cover part of this, so extend it rather than
duplicate it.

### 2. Golden vectors
`tests/conformance/opv1-vectors.json`, with one entry per case:

```json
{ "name": "hello_v3_h264", "hex": "4f505631…", "decoded": { "type": "Hello", "version": 3, "codec": "h264", … } }
{ "name": "truncated_header", "hex": "4f5056", "error": "Truncated" }
```

Include valid packets of every type, boundary values (max lengths, `u64::MAX`
timestamps), truncated packets, unknown types, and oversized lengths. Generate the
valid vectors from the Rust implementation with a small `cargo run --example
gen-vectors`, then check them in. They're data, not generated at test time.

### 3. Rust: one module
Move OPV1 framing into `crates/orchard-transport/src/opv1.rs`: a pure, allocation-light
byte parser and serializer, with no I/O. Make it `no_std`-friendly, if cheap.
`windows-host` and `src-tauri` depend on it, and their copies are deleted. Add a test
that runs every vector, plus a fuzz target, `opv1_parse.rs`.

### 4. Swift: one module
`apple-client-core/OrchardStreamCore` becomes the only Swift implementation. Delete
the duplicated types in `macos-host/.../Protocol.swift` and
`macos-client/.../main.swift`, and import `OrchardStreamCore` instead (`macos-host`
already depends on it). Add an XCTest that loads the JSON vectors from
`tests/conformance` (via a package resource, or a path relative to `#filePath`).

### 5. Kotlin: one file
Extract `Opv1Protocol.kt` (encode and decode) used by both `StreamClient.kt` and
`ScreenHostService.kt`. Add a JVM test that reads the JSON vectors (copy them into
`src/test/resources` with a Gradle `copy` task from the repo path, so there's still
one source).

### 6. Alternative to consider: generate the code
If the packet set keeps growing, describe the packets once (a small schema in TOML or
JSON, or a tool like Kaitai Struct) and generate the Rust, Swift and Kotlin codecs. Only
do this if hand-written code plus shared vectors proves to be a maintenance burden.
Shared vectors alone catch most drift for much less effort. Record the decision in the
design doc.

## Verify

`cargo test`, `swift test` (on the Mac) and `./gradlew test` all run the same vector
file. CI fails if any language disagrees. Ask WS-01 (or do it yourself, if WS-01 has
merged) to add the Swift and Android jobs as blocking. Then run the real-device smoke
tests on every pair of host and client.

## Done when

- The spec doc exists.
- One implementation remains per language, and the duplicate code is deleted.
- Every language passes the same vector file in CI.
