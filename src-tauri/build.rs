// Build script for the Tauri shell.
//
// Native video build flags (WS-07 / TOOL-04):
//   * Windows (MSVC): /W4 /WX /permissive- /std:c++20. Warnings are errors, so
//     a new warning in OrchardNativeVideoWindows.cpp fails the build.
//   * Opt-in sanitizer: set ORCHARD_NATIVE_SANITIZE=address to compile the
//     native video translation unit with /fsanitize=address. MSVC only
//     supports AddressSanitizer; other values print a warning and are ignored.
//     The instrumented code lives in a static library, so the final Rust link
//     must also carry the ASan runtime. The supported way to run the native
//     helpers under ASan on Windows is
//       powershell -File src-tauri/native-video-windows/tests/run-tests.ps1
//     which links and runs the harness with the ASan runtime.
//   * Clang (macOS) keeps the flags configured in the macOS block below.

fn main() {
    #[cfg(target_os = "macos")]
    {
        // The native video surface is a thin AppKit/AVFoundation layer with a C
        // ABI. It is compiled per-target so the Rust transport can hand it
        // complete HEVC access units without a Swift runtime dependency.
        cc::Build::new()
            .file("native-video/OrchardNativeVideo.mm")
            .flag("-fobjc-arc")
            .flag("-std=c++17")
            .flag("-Wno-unused-parameter")
            .compile("orchard_native_video");
        println!("cargo:rustc-link-lib=framework=AppKit");
        println!("cargo:rustc-link-lib=framework=AVFoundation");
        println!("cargo:rustc-link-lib=framework=CoreMedia");
        println!("cargo:rustc-link-lib=framework=CoreVideo");
        println!("cargo:rustc-link-lib=framework=VideoToolbox");
        println!("cargo:rustc-link-lib=framework=QuartzCore");
        println!("cargo:rustc-link-lib=framework=Foundation");
        println!("cargo:rustc-link-lib=c++");
        println!("cargo:rerun-if-changed=native-video/OrchardNativeVideo.mm");
    }
    #[cfg(target_os = "windows")]
    {
        // Windows presenter: D3D11 + DXGI flip swapchain + Media Foundation.
        let mut build = cc::Build::new();
        build
            .file("native-video-windows/OrchardNativeVideoWindows.cpp")
            .flag("/std:c++20")
            .flag("/EHsc")
            .flag("/utf-8")
            .flag("/W4")
            .flag("/WX")
            .flag("/permissive-");

        println!("cargo:rerun-if-env-changed=ORCHARD_NATIVE_SANITIZE");
        match std::env::var("ORCHARD_NATIVE_SANITIZE") {
            Ok(value) if value.eq_ignore_ascii_case("address") => {
                build.flag("/fsanitize=address").flag("/Zi");
                println!(
                    "cargo:warning=ORCHARD_NATIVE_SANITIZE=address: native video is instrumented; \
                     the Rust link still needs the ASan runtime (use the tests/run-tests.ps1 harness)"
                );
            }
            Ok(value) if !value.is_empty() => {
                println!(
                    "cargo:warning=ORCHARD_NATIVE_SANITIZE={value} is not supported by MSVC; \
                     only 'address' is available on Windows"
                );
            }
            _ => {}
        }

        build.compile("orchard_native_video_windows");
        for library in [
            "mfplat", "mf", "mfuuid", "d3d11", "d3d10", "dxgi", "ole32", "user32", "gdi32",
        ] {
            println!("cargo:rustc-link-lib={library}");
        }
        println!("cargo:rerun-if-changed=native-video-windows/OrchardNativeVideoWindows.cpp");
        println!("cargo:rerun-if-changed=native-video-windows/OrchardNativeVideoWindowsSupport.h");
    }
    tauri_build::build();
}
