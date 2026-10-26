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
