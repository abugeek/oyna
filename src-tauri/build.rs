// Build script for the Tauri shell.
//
// Native video build flags (WS-07 / TOOL-04):
//   * Windows (MSVC): /W4 /WX /permissive- /std:c++20. Warnings are errors, so
//     a new warning in OrchardNativeVideoWindows.cpp fails the build.
//   * macOS (Clang): -Wall -Wextra -Werror -std=c++20 -fobjc-arc -fblocks.
//     Warnings are errors, so a new warning in OrchardNativeVideo.mm fails the
//     build.
//   * Opt-in sanitizer: set ORCHARD_NATIVE_SANITIZE=address|thread|undefined.
//     On Windows only "address" is available (/fsanitize=address); other values
//     print a warning and are ignored. On macOS the native unit is built with
//     the matching -fsanitize flag and the final Rust link gets that clang
//     runtime, because Rust links with -nodefaultlibs. The supported way to
//     exercise the native video helpers is the non-GUI harness:
//       src-tauri/native-video/tests/run-tests.sh address   # or thread
//   * The Tauri app itself was not launched under a sanitizer: the macOS screen
//     is locked and the operator runs device tests separately.

fn main() {
    #[cfg(target_os = "macos")]
    {
        // The native video surface is a thin AppKit/AVFoundation layer with a C
        // ABI. It is compiled per-target so the Rust transport can hand it
        // complete HEVC access units without a Swift runtime dependency.
        let mut build = cc::Build::new();
        build
            .file("native-video/OrchardNativeVideo.mm")
            .flag("-fobjc-arc")
            .flag("-fblocks")
            .flag("-std=c++20")
            .flag("-Wall")
            .flag("-Wextra")
            .flag("-Werror");

        println!("cargo:rerun-if-env-changed=ORCHARD_NATIVE_SANITIZE");
        match std::env::var("ORCHARD_NATIVE_SANITIZE") {
            Ok(value) if !value.is_empty() => {
                let sanitizer = value.to_ascii_lowercase();
                let runtime = match sanitizer.as_str() {
                    "address" => {
                        build
                            .flag("-fsanitize=address")
                            .flag("-fno-omit-frame-pointer");
                        Some("clang_rt.asan_osx_dynamic")
                    }
                    "thread" => {
                        build.flag("-fsanitize=thread");
                        // TSan's runtime plus the uninstrumented Rust std exceeds
                        // ld64's compact-unwind personality limit.
                        println!("cargo:rustc-link-arg=-Wl,-no_compact_unwind");
                        Some("clang_rt.tsan_osx_dynamic")
                    }
                    "undefined" => {
                        build
                            .flag("-fsanitize=undefined")
                            .flag("-fno-sanitize-recover=all");
                        Some("clang_rt.ubsan_osx_dynamic")
                    }
                    _ => {
                        println!(
                            "cargo:warning=ORCHARD_NATIVE_SANITIZE={value} is not recognized; \
                             use address, thread or undefined"
                        );
                        None
                    }
                };
                if let Some(runtime) = runtime {
                    // Rust links the final binary with -nodefaultlibs, so the
                    // compiler driver does not add the sanitizer runtime for
                    // the instrumented static library. Query the compiler that
                    // cc actually uses: the runtime must match its version, and
                    // a `clang` earlier on PATH may be a different LLVM.
                    let compiler = build.get_compiler();
                    match std::process::Command::new(compiler.path())
                        .arg("--print-resource-dir")
                        .output()
                    {
                        Ok(output) if output.status.success() => {
                            let dir = String::from_utf8_lossy(&output.stdout).trim().to_string();
                            println!("cargo:rustc-link-search=native={dir}/lib/darwin");
                            println!("cargo:rustc-link-lib=dylib={runtime}");
                            println!("cargo:rustc-link-arg=-Wl,-rpath,{dir}/lib/darwin");
                        }
                        _ => println!(
                            "cargo:warning=could not read `--print-resource-dir` from {}; \
                             link {runtime} into the final binary manually",
                            compiler.path().display()
                        ),
                    }
                }
            }
            _ => {}
        }

        build.compile("orchard_native_video");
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
                build.flag("/fsanitize=address");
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
