# OYN2 parser and crypto fuzzing

These targets exercise the hostile-input surface of `oyna-transport`:
the OYN2 packet parser, the AES-256-GCM media open path, and the receiver state
machine (including FEC/NACK bookkeeping). Other targets cover its motion
and audio parsers, the OYN1 framing and message parsers in `oyna-protocol`, and
the capabilities document in `oyna-viewer`; `cargo +nightly fuzz list` shows
them all.

```bash
cargo install cargo-fuzz --locked
cargo +nightly fuzz run packet
cargo +nightly fuzz run crypto
cargo +nightly fuzz run receiver
```

Run each target for at least the time in `docs/verification/latency-and-fuzz.md`
before a release. A crash writes `crash-*` into `fuzz/artifacts/<target>/`; keep
the reproducer in `fuzz/corpus/<target>/` after fixing it so it stays a
regression case.

The targets deliberately do not construct a sender, open sockets, or touch the
platform clients. They are deterministic and suitable for CI on a nightly
toolchain.
