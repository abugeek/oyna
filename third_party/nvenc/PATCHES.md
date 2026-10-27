# Local patches to nvenc 0.1.0

Upstream: https://crates.io/crates/nvenc 0.1.0 (MIT). Vendored so the host can
force real IDR frames.

1. `src/safe/encoder.rs`, `encode_picture`: when `ty` is `NVencPicType::IDR`, set
   `encode_pic_flags` to `ForceIDR | OutputSpspps`. The crate only set `picture_type`,
   which NVENC ignores when picture type decision is enabled (`enable_ptd: true`, as
   the Windows host configures it). Without the flags a forced keyframe request
   produced a P frame (or CRA for HEVC) that the host still labelled a keyframe, so
   loss recovery, late joins and ABR restarts never got an IDR.
   Verified in docs/verification/windows-host-idr.md.

2. `src/safe/session.rs`, `src/lib.rs`, `src/sys/result.rs` (RUST-02): `nvenc_init().unwrap()`
   in `open_dx`/`open_gl` panicked (aborting under `panic = "abort"`) on machines without
   `nvEncodeAPI64.dll`, before `windows-host` could fall back to the WMF encoder. Replaced with
   `?` via a new `NVencError::LibraryLoad` variant (appended last so the
   `NVencResult -> NVencError` transmute discriminants stay valid) and a
   `From<libloading::Error>` impl. Also replaced the `unwrap()` in
   `NVENCLibrary::create_instance` with `?`. The loader is split into
   `load_library(name)`, so `missing_library_is_an_error_not_a_panic` can
   exercise the real "DLL not found" path on a machine that has NVENC.
3. `Drop` impls in `src/safe/{encoder,bitstream,input_buffer}.rs` (RUST-02): no longer
   `unwrap()` (a panic in `Drop` during unwinding aborts); failures are logged with
   `tracing::warn!`. Debug `println!`s in `Drop` replaced with nothing/structured logging.
   New `tracing` dependency.
