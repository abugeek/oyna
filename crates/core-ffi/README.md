# orchardpane-core-ffi

UniFFI bindings of `orchardpane-core` for the native apps: Swift and Kotlin now,
C# later through `uniffi-bindgen-cs`. It exposes device identity, pairing, trust
and permissions as plain values and byte strings. Media does not go through it.

Each app implements `PlatformKeyStore` (Keychain, Android Keystore, Windows
CNG/DPAPI) and passes it to `Core`. Generated code is not committed.

## Generate

```bash
cargo build -p orchardpane-core-ffi
cargo run -p orchardpane-core-ffi --features bindgen --bin uniffi-bindgen -- \
  generate --library target/debug/liborchardpane_core_ffi.dylib \
  --language swift --out-dir target/uniffi-swift
```

Use `--language kotlin` for Kotlin, and the `.so` or `.dll` of the target
platform. Kotlin needs `net.java.dev.jna:jna` (`@aar` on Android).

## Test

`scripts/swift-smoke.sh` (macOS) builds the core, generates the Swift bindings
and runs `tests/swift/main.swift`, which acts as an app: it implements the key
store, pairs devices by comparison, introduces and revokes, checks the unlock
refusal and reloads from disk.

## Naming

Error fields must not be called `message`: Kotlin errors are `Throwable`s and
the generated property would clash with `Throwable.message`.
